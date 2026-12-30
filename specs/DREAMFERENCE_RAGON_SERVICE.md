# The Ragon service: one service, one port, one design on Linux, Windows and Mac

**Status:** specification only, nothing of it is built. **Decided by the owner** on 2026-12-29 in three rounds, 48 answers (§0.2), and six rulings of 23:52Z the same day: [FRONTDOOR](./DREAMFERENCE_FRONTDOOR.md) stands wherever the two differed. Five answers of 2026-12-30 on company networks came after them (§0.2). FrontDoor is the design of the site; this document says how each machine runs it (§18). **Built** in steps by the dates of FrontDoor's stages, 0.9.13 and 0.9.14 (§16); it gates 1.0. **Tracker:** ragon-tracker #5426, specification #5434, steps #5437, #5439, #5441, #5442, #5444, #5445, #5446, #5448, #5449, #5450, #5451, #5452, #5478 and #5117, gate #5432 (§16), company network #5514.

## 0. How to read this

### 0.1 The design in ten lines

1. The primary of a cluster and each of its nodes run one Ragon service. It starts when the machine starts, before anybody signs in.
2. It runs under its own hidden account, which nobody can sign in with and which cannot read a user's files.
3. It is a supervisor. It starts, watches, limits and stops the parts: everywhere the model server and what serves it; on the primary also the door, accounts, search, speech, the bridges, the forge, remote access and the web pages.
4. One port is open to the network. On the primary it is the door, 443, for everybody. On a node it accepts only the primary. Every part is behind it, on the machine only.
5. The door checks who is asking. The parts trust the door and nobody else. A node knows no user.
6. The primary and its nodes talk over these ports, with certificates that the primary's authority issues at pairing. SSH is not needed.
7. An agent's work, Night Shift and everything else on a user's files never run in the service and never on a node. Night Shift and benchmark runs execute on the primary. Other client work follows FRONTDOOR §2.8. On the primary all of it runs as that user, limited and sandboxed.
8. The parts share one memory budget, one log folder, one status and one list of allowed destinations.
9. `ragon-admin` controls it, `ragon update` updates it and goes back when it does not answer, uninstall leaves the machine as it was.
10. A client, a machine that only uses a cluster, installs nothing that runs in the background.

**Words.** *Primary*, *node* and *cluster* are those of [FRONTDOOR §1.1](./DREAMFERENCE_FRONTDOOR.md): a node computes the model for one primary, holds no user data and serves no client; a single machine is a primary with no nodes. *Machine* means either, a primary or a node. Names that exist (`ragon-node`, `node.json`, node id) are used on both, and "a Mac node" or "a Windows node" in the name of a document or of today's product says nothing about the place in a cluster. *Service*: the one system service of a machine. *Supervisor*: its main process. *Part*: a program the supervisor is responsible for. *Door*: the primary's listener on the network and the part behind it; a cluster has one. *Node port*: a node's one listener on the network, which accepts only the primary; the same program serves it. *Door port*: the number of a machine's one port, 443, or the one that an administrator named instead (S5.3); where a rule or a test says 443, it means the door port. In §13 and §16, which speak of both kinds of machine, "the door" and "the front port" mean that one listener of the machine in question. *Service account*: the hidden account. *Peer*: the other end of a pairing, so for a node its primary, and for the primary each of its nodes. *Helper definition*: an entry in the system's own manager that starts nothing by itself (§2.1). *Start point*: the moment from which a start is timed, for every rule of this document: the start of the system's kernel, or, on a machine whose disk waits for a password, the unlock. *Outward*: opened by the service towards another machine. A connection that the service accepts is not outward.

**Rules** are numbered `S<section>.<number>`. MUST is a rule and names one test. A test is written `path::name`; **none of the named tests exists yet**, and the other model family writes them first (A20). SHOULD is a recommendation.

**Facts** about an operating system carry a source mark, `[D25]` and so on (Sources, at the end). What nobody has read or measured is marked **(guess)** and has to be measured in the step that builds it.

### 0.2 The owner's answers and where they are

The text is the owner's record, word for word. The last column names the ruling of 2026-12-29T23:52Z that replaced an answer or a part of it; then the ruling is in force and not the text. The rulings, each "FrontDoor stands":

- **a.** Night Shift and all agent work run on the primary; only model calls go to nodes.
- **b.** Before 1.0 no node holds a copy of the accounts or of the site's key. Moving the primary is a restore from the backup with a guided command.
- **c.** The primary's certificate authority issues the certificates of the nodes. A key without an authority stays only where a client meets a site.
- **d.** There is one door, on the primary. A node's service has one port, which accepts only its primary and serves no pages and no accounts.
- **e.** The primary is a full node with the door besides.
- **f.** A conversation goes home first. It moves only when its home is gone, or full past the queue wait, and then to any platform.

| Answer | Text | Section | Ruling |
|---|---|---|---|
| A1 | Mac advisor: the STAGE itself is the system service; no relay at all. | 13 | – |
| A2 | Account: a dedicated hidden service account (no login), created by setup, said plainly, one admin password. | 3, 8.1 | – |
| A3 | Starts at boot, before anyone logs in. | 2.2, 11 | – |
| A4 | Weights, records, logs in a system folder owned by the service, readable by the user; weights already in a home are moved once, not downloaded again. | 4, 12 | – |
| A5 | Release: three-Mac advisor as a service in 0.9.12 if proven before the release is ready, else 0.9.13. The ROOT RELAY NEVER LANDS. | 13, 16 | – |
| A6 | Tomorrow's 08:00Z run with the root relay on our own Macs: yes, as evidence for the model chain; relay removed after. | 13 | – |
| A7 | The ordinary Mac node becomes a system service too, in 0.9.13, after the advisor proves the pattern. | 2.2, 16 | – |
| A8 | Service account rights: read weights, write own logs and records, GPU, its ports; nothing of the user's (files, keychain, repositories). | 3 | – |
| A9 | Keys: as now, exchanged at setup, kept in the service's folder, readable by the service only. | 4.2, 5.5 | c: a node's certificate comes from the primary's authority |
| A10 | Status between the Macs over the stage link itself; no remote login after setup. | 13 | – |
| A11 | Setup: one command on each Mac (last stage first), services pair by a short code on screen; no remote login needed. | 5.5, 13 | – |
| A12 | Link: fastest measured (cable, Thunderbolt, Wi-Fi), fixed at setup, re-measured at each start, status says a fall-back. | 13 | – |
| A13 | ONE DESIGN on Linux, Windows and Mac: one Ragon service per machine under its own service account, started at boot; spec first, built in 0.9.13. | 2, 16 | – |
| A14 | Linux: a systemd SYSTEM unit runs the same container under a 'ragon' service user; host-safety checks stay. | 2.4, 10, 11 | – |
| A15 | Clients talk to it on the same local port and API as now. | 5.1 | d: on the primary only; a node has no local port for programs |
| A16 | Control: any admin of the machine through ragon-admin (admin password when the service changes). | 8.2 | – |
| A17 | Updates: ragon update as now, restarts the service, rolls back if it does not answer; no silent updates. | 8.3 | – |
| A18 | Uninstall removes service, account and folders; weights on request; a check proves the machine is as before. | 8.5 | – |
| A19 | Existing nodes move over automatically at update, one admin password, old way restorable for one version. | 8.4 | – |
| A20 | Build: spec this week by engine and node leads, other-family review; tests first by the other family; Mac advisor first; strongest models; security look at the account's rights stays in the 3.0 programme unless a plain serious fault shows. | 16 | – |
| B1 | The line: serves the machine or the network = SERVICE (model server, gate, sidecars, forge, remote access, bridges, jobs listener); works on a user's files = the USER'S program (agent, Night Shift work, code and file indexes, desktop app). | 1 | – |
| B2 | ONE supervisor service per machine that starts, watches and restarts the parts as its children; one status. | 2 | – |
| B3 | Sidecars (web search, image search, speech-to-text): children of the service, loopback only. | 7.1 | d: on the primary only |
| B4 | ONE FRONT PORT per node to the network; everything else on loopback behind it (the gate is the door: TLS, accounts, paths). | 5.1 | d: one door, on the primary; a node's port accepts only its primary |
| B5 | NODE TO NODE over the front port with paired keys; SSH no longer needed. REPLACES "a second node is managed over SSH through one forced command, never an open port". | 5.5, 5.6, 14 | c, d: between the primary and its nodes, never between two nodes; certificates of the authority. "SSH no longer needed" stays |
| B6 | Discovery: the service announces itself, clients browse as now; found again by node id, never a stored address. | 5.4 | – |
| B7 | Messenger bridges: children of the service, each off until its command turns it on; Signal's separate account folded in. | 7.2 | – |
| B8 | Remote access: the overlay client is a child of the service; outside traffic enters by the same front port; relay box unchanged. | 7.4 | d: the port is the primary's door |
| B9 | Node jobs: the service accepts them; each runs as the PAIRED USER, capped and sandboxed, never as the service account. | 6 | a: persons' jobs on the primary only; a node takes an administrator's plain job from its primary |
| B10 | Web UI and admin pages: part of the service on a node, behind the front port; on a client the user's program. | 1.2, 7.5 | d: on the primary, none on a node |
| B11 | Forge: child of the service, behind the front port. | 7.3 | d: on the primary only |
| B12 | Accounts and sign-in: in the service, checked at the front port for everything; parts behind trust the door. | 5.3 | b, d: on the primary only; a node has no accounts |
| B13 | Night Shift: the service's clock starts it; the work runs as the user who queued it. | 6.4 | a: the primary's service |
| B14 | Air gap and egress audit: the audit covers the service and every child, one allowlist; with the air gap on the service opens nothing outward; on all three systems. | 9 | – |
| B15 | Logs: one folder owned by the service, one command, size-capped; nothing leaves the machine. | 4.3 | – |
| B16 | Host safety: the supervisor holds one memory budget for every child on every system. | 11 | – |
| B17 | Clients install NOTHING that runs in the background; only a node has the service. | 1.3 | none; "a node" reads as a primary or a node |
| B18 | Children: containers where they are containers today (Linux model server, sidecars), plain programs otherwise. | 2.4, 10 | – |
| B19 | When: spec in 0.9.13; build in steps over 0.9.13 and 0.9.14 (supervisor and front port, model server, sidecars, node-to-node without SSH, bridges, forge, remote access); done before 1.0. Nothing in 0.9.12 except the Mac advisor if proven. | 16 | none; the dates are those of FrontDoor's stages (§16.5) |
| B20 | 1.0 GATE: "one service, one port, one design on every platform" gates 1.0 (adds to the gate; may move its date). | 16 | – |
| C1 | Front port for clients: HTTPS with HTTP/2, the same API paths as today, streaming as server-sent events; HTTP/1.1 still accepted. | 5.2 | d: the port is the primary's door |
| C2 | Node-to-node control: HTTP/2 with JSON bodies and a written schema. | 5.6 | d: between the primary and its nodes |
| C3 | Engine data path (advisor stages, anything split across machines): our own framed binary over TLS/TCP: a small FlatBuffers header, then raw tensor bytes, zero-copy; several streams on fast links. | 13 | – |
| C4 | Identity between nodes: mutual TLS with the keys exchanged at pairing; one mechanism for control and engine link. | 5.5, 13 | c: the certificates are signed by the primary's authority; for the engine link see Q15 |
| C5 | Inside a machine: loopback HTTP as today, on ports only the service account can use. | 5.7 | – |
| C6 | Model sync: content-addressed chunks over the front port, resumable, verified by hash; replaces rsync over SSH. | 5.8, 12 | d: a node gets its models from its primary |
| C7 | Reliability rules chosen: every request has a deadline and can be cancelled; retries only for requests marked safe to repeat, with a request id. (NOT chosen in this round: one health path for every part; versioned messages across one release. The spec may still propose them; they are not owner rules.) | 5.9 | – |
| C8 | Fast links: BUILD THE RDMA PATH FOR DGX SPARK PAIRS NOW (not "TCP first, measure"). | 13 | – |

**Company networks.** On 2026-12-30 the owner answered twelve questions on running Ragon inside a large company network, a bar for 1.0 on one site. Five of them say what the service does:

| Answer of 2026-12-30 | Text | Section |
|---|---|---|
| 2 | Discovery: the company's DNS name is the normal way in a company (a DNS service record read when present); multicast is a convenience that may be off. | 5.11 |
| 3 | Certificates: the door can present a certificate issued by the company for its name; the primary's own authority stays for the node links only. | 5.11 |
| 4 | Trust: a "company network" mode: nothing listens beyond loopback except the door and the node port, both with TLS and identity; the home default (trusted LAN) stays. | 5.11 |
| 5 | Outbound: honour the system's proxy settings and the company's trusted certificates everywhere that goes out; one test behind an inspecting proxy. | 9.3 |
| 7 | Routed networks: primary and nodes may sit in different subnets with firewalls between: one documented port per needed direction, by name, no multicast, no SSH. | 5.11 |

The others (6 and 8 to 12) are not this document's; ragon-tracker #5514 carries them.

### 0.3 Where two decisions meet

This table is about answers and decisions that meet outside the six rulings. Where a later round and an earlier decision differ, the later one decides, and this table says so. What the six rulings changed is in §0.2, and every point of contact with FrontDoor is in §18.

| What meets | What holds |
|---|---|
| A1, the stage itself is the service; B2, one supervisor starts every part | B2 is the later one. Until the supervisor's step N1 the stage has a system job of its own, as A1 says it; from N1 on it is the supervisor's child (§13.1). No relay in either form. Asked as Q10 |
| FRONTDOOR R50, an earlier round: with the air gap on, traffic inside the cluster stays allowed; B14: the service opens nothing outward | B14. The service opens no connection to a peer either; it still answers one that comes in (§9.1). The six rulings do not name this point. Asked as Q11 |
| AUTH §10, an earlier round: a request without a sign-in is served until 1.0; A15, the local port stays as it is; B12, everything is checked at the front port | From the network B12 holds from step N2 on. The local face of the primary keeps the old behaviour until 1.0, for the paths that hold nothing of a person (S5.30). Asked as Q9 |
| FRONTDOOR R36 and the rule on SSH in AGENTS.md; B5, no SSH between machines | B5, between the primary and its nodes. The old way lives on only inside a cluster that is being updated (A19, §8.4) |
| A4, moved once and not downloaded again; a file that turns out damaged | A4. The move downloads nothing. It ends before the change, and a person decides on a download (S12.12) |
| C3, raw tensors over TLS; C8, RDMA for a pair of DGX Sparks | C8, for the tensor bytes on a direct cable between two DGX Sparks. The header, every other byte and every other pair stay with C3 |
| C4, mutual TLS as the identity; C8 | The identity stays with C4: the ends agree on RDMA over that connection. The bytes on the cable are not protected by it. Asked as Q2 |
| C7, a request can be cancelled; B9, a job goes on without its sender | A request and a job are two things. The request ends when the job is on disk (S6.16) |
| C8, "now"; B19, the order of the steps | RDMA comes in 0.9.13 (E11), on the link of step E8, and does not wait for the front port to carry the link (E10, 0.9.14) |
| C8, RDMA without encryption on a direct cable; answer 4 of 2026-12-30, TLS on everything in company-network mode | Answer 4, in that mode only: the cable then carries TLS. Asked as Q21 |
| B8, the overlay and the relay box stay as they are; answer 5 of 2026-12-30, everything that goes out honours the proxy | Both: what cannot pass a proxy is not led round it, and says so. Asked as Q22 |

## 1. The line between the service and the user's program

### 1.1 The rule

What serves the machine or the network belongs to the service. What works on a user's files belongs to that user (B1). When one thing does both, it is cut in two at that line.

- **S1.1.** Every program Ragon installs on a primary or a node MUST be in the table of §1.2 on exactly one side. Test: `tests/test_ragon_service_line.py::test_every_installed_program_is_on_one_side`.
- **S1.2.** No process of the service account may open a file under a user's home, in a repository of a user, or in a user's keychain or credential store; it MUST be refused by the system and not only by our code. Test: `tests/test_ragon_service_line.py::test_the_service_account_is_refused_in_a_home`.
- **S1.5.** The proof of S1.2 MUST be taken separately as the supervisor and as each part, and by every way to a home: its path, a link to it, a home outside the usual folder, and a second mount. Test: `tests/test_ragon_service_line.py::test_every_identity_is_refused_by_every_way`.

### 1.2 Who owns what

| Thing | Side | Runs on | Why, and what is cut |
|---|---|---|---|
| Supervisor | service | both | §2 |
| Door (today: the model gate, the cluster's door, the paths of the web server) | service | the primary; on a node only the node port | §5 |
| Model server | service | both | §10 |
| Accounts and sign-in | service | the primary | B12 |
| Web search, image search, speech-to-text | service | the primary | B3 |
| Bridges: Signal, Matrix with its homeserver, Telegram, Discord and the others of `ragon chat` | service | the primary | B7. A bridge passes a message on; the answer is written by an agent run of the user |
| Forge | service | the primary | B11 |
| Overlay client, its control plane, the tunnel to the relay box | service | the primary | B8 |
| Jobs listener, Night Shift's clock | service | the listener on both, on a node for an administrator's plain jobs only; the clock on the primary | B9, B13. The jobs and the night's work are the user's |
| Web pages and Admin pages | service | the primary | B10. The pages are the service's; the agent, the files and the threads behind them are the user's (S1.3) |
| Node monitor | service | both | It watches the parts; it becomes part of the supervisor |
| `ragon` in a terminal, the desktop app, the IDE extension | user | the user's computer, or the primary | They work on the user's files |
| The agent behind a web page, a phone message or an automation | user | the primary; for an automation as FRONTDOOR §2.8 says | S1.3 |
| Night Shift's work, automations, benchmark runs | user | the primary; for automations as FRONTDOOR §2.8 says | B13 |
| Code index, local file index | user | the primary, the user's computer | They read the user's files. Their memory is counted (§11) |
| Mail, Drive and Calendar service (`google_service.py`) | user | the primary | It holds the key to one person's mail. A8 keeps that out of the service account |
| `ragon sync` agent | user | the primary, the user's computer | It reads the user's threads. The hub's address is a path of the door |

- **S1.3.** The web part MUST NOT hold an agent, a thread or a user's file. It asks the primary's job door of §6 for the signed-in user's own agent server, and passes its stream on. Test: `tests/test_ragon_service_line.py::test_the_web_part_starts_the_agent_as_the_user`.
- **S1.6.** What the table gives to the primary alone MUST NOT run on a node, whatever was installed there before. Test: `tests/test_ragon_service_line.py::test_a_node_runs_nothing_of_the_primary`.

### 1.3 A client

- **S1.4.** A client install MUST create no service, no scheduled task, no start-up entry and no listening port. `ragon web` and the desktop app run on a client while the user runs them. Test: `tests/test_ragon_service_line.py::test_a_client_install_leaves_nothing_in_the_background`.

Today `ragon web start` writes a per-user unit or a launchd agent, also on a client. That start is dropped on clients; `ragon web serve` in a terminal and the desktop app stay (§14, row 22).

## 2. The supervisor and its children

### 2.1 One supervisor

The supervisor is the existing crate `ragon-rs/supervisor`, which already runs the Mac node and the Windows node. Its `fleet.rs` has what a set of parts needs: restart with a growing pause, a stop after a crash loop, the check for a taken port, a memory share for each part, the order in which parts are stopped when memory is short, and one status line for each. It is extended to Linux. There is no second supervisor and no Python in this process.

**What is counted.** On a primary and on a node there are four kinds of thing, and the gate (S16.1) knows no fifth:

| Kind | What it is | Number |
|---|---|---|
| Service | the job `ragon-node` that the system starts at boot and that stays. Its small helpers belong to it and end with it: the guards and the second process of §2.2, the forwarders of §5.7, and on Windows `ragon-rescue` when it is the parent of the service (UPDATE_ROLLBACK §7) | exactly one |
| Part | a process that the supervisor starts, or the container behind a part's helper definition; it runs as the service account | those of `parts.json` |
| Helper definition | a socket, a unit or a task that root owns and the release lists by name: the door's socket, the container units (§2.4), the job doors (§6.2), the recovery job of UPDATE_ROLLBACK. launchd, systemd and the Task Scheduler show each as an entry of its own | as listed; none is a service |
| User's program | started by a person, or through a job door; it runs as that person | any |

What belongs to the system or to others (Docker, Avahi, the graphics driver) is none of ours and is not counted. The stage's own job is the one exception, from step E2 to step N1 (§13.1).

- **S2.1.** A primary and a node MUST each have exactly one Ragon service, and every running Ragon process that is not a user's belongs to it. Test: `ragon-rs/supervisor/tests/service_one.rs::every_part_belongs_to_the_one_service`.
- **S2.2.** The supervisor MUST start, watch, limit, restart and stop every part, itself or through that part's helper definition, and no part starts another part. Test: `ragon-rs/supervisor/tests/service_children.rs::only_the_supervisor_starts_a_part`.
- **S2.3.** When the supervisor is stopped, every part MUST be gone within 60 seconds, 30 of them for running answers (S8.9); when it dies or is killed, within 30. Test: `ragon-rs/supervisor/tests/service_children.rs::a_killed_supervisor_leaves_no_part`.
- **S2.4.** A part that fails MUST NOT stop another part, except one that names it as needed (§2.3). Test: `ragon-rs/supervisor/tests/service_children.rs::one_failed_part_leaves_the_others`.
- **S2.14.** A helper definition MUST be on the release's list and leave no process running unless the service or an administrator has asked for one. Test: `ragon-rs/supervisor/tests/service_one.rs::a_helper_runs_nothing_by_itself`.
- **S2.15.** A supervisor that is stopped as a whole, or whose main loop has not moved for 60 seconds, MUST be ended and started again on each of the three systems. Test: `ragon-rs/supervisor/tests/service_one.rs::a_stopped_supervisor_is_ended_and_started_again`.

### 2.2 How each system starts it

The name is `ragon-node` everywhere. It exists on the Mac and on Windows today, so a machine that has it keeps it; the name says nothing about its place in the cluster.

| | Linux | Mac | Windows |
|---|---|---|---|
| Kind | systemd system unit `ragon-node.service` | LaunchDaemon `ai.dreamference.ragon-node` | service `ragon-node` in the service manager |
| Definition | `/etc/systemd/system/`, owned by root | `/Library/LaunchDaemons/`, owned by root | the service manager's own store. Who may change it is a right on the service itself; setup sets it to administrators only, and S3.4 checks it |
| Account | `User=ragon` | `UserName` `_ragon`; the key only works in the system domain [D8] | `NT SERVICE\ragon-node` |
| Starts at boot | `WantedBy=multi-user.target`; setup enables the unit, the line alone does nothing | `RunAtLoad` | automatic start |
| Starts again after a crash | `Restart=always` | `KeepAlive`; launchd starts a job at most once every 10 seconds by default [D8] | recovery actions, as the installer sets them today |
| Hung supervisor | `WatchdogSec`: systemd ends a service that stops sending its sign of life [D25] | none in launchd that we know of **(guess)**. A second small process, made like today's guard (`macos_guard.rs`), waits for a sign of life and ends the supervisor when none came for 60 s; launchd then starts it again. A thread inside the supervisor would not do, because it stops with its process | the same second process; the recovery actions answer an end, not a hang |
| Ends the parts with it | the unit's control group; for a container, S10.8 | the guard process of today (`macos_guard.rs`), one for each part | a job object that ends its processes when its last handle closes [D1]. The handle is not inherited, and each part is made suspended, put into the job and only then let go, as `windows_job.rs` does today |

That the system starts the service is not yet an answer: how soon one has to come is S11.20.

**Mac, local network.** Apple writes in TN3179: "macOS automatically allows local network access by: Any daemon started by `launchd`; Any program running as root; Command-line tools run from Terminal or over SSH, including any child processes they spawn", and "The exception for `launchd` daemons doesn't apply to `launchd` agents." [D20] So the service is a daemon and never an agent, and it needs no root and no question to the user. The measurement of this on our Macs, and what is still open in it, is in §13. If a release of macOS changes the rule, the machine says so and stops there; Ragon never goes round the question.

**Mac, disk encryption.** With FileVault on, macOS starts no daemon until somebody has unlocked the disk ([MAC_NODE §4.2](./DREAMFERENCE_MAC_NODE.md)). "Before anyone logs in" (A3) then means after that one unlock. Setup says it in one sentence.

- **S2.5.** After a restart of the machine with nobody signed in, the service MUST run and the machine's one port answer: the door to everybody, the node port to the primary. It is timed from the start point (§0.1). Test: `tests/test_ragon_service_boot.py::test_the_door_answers_with_nobody_signed_in`.
- **S2.6.** The service's program and definition MUST be owned by root or the administrators, so that the service account cannot change either. Test: `tests/test_ragon_service_account.py::test_the_service_cannot_change_its_own_program`.

### 2.3 The parts

A part is a row in one file, `parts.json`, inside the release. It is not a user's setting.

| Field | Meaning |
|---|---|
| `id`, `label` | the name in the status and in the log |
| `where` | `primary`, `node` or `both`, as in §1.2 (S1.6) |
| `needs` | parts that must be ready first |
| `kind` | `program` or `container` (§2.4) |
| `listens` | its loopback port or socket |
| `outward` | the names it may reach outside the machine; empty for most (§9) |
| `memory` | its share of the budget (§11) |
| `shed` | its place in the order of stopping when memory is short |
| `on` | `always`, `node setting`, or `own command` (the bridges) |
| `ready` | how readiness is asked |

- **S2.7.** A part that is not in `parts.json` MUST NOT be started; the file is the installed release's. Test: `ragon-rs/supervisor/tests/service_parts.rs::an_unknown_part_is_refused`.
- **S2.8.** A part MUST be confined to its own folder: it reads and writes `parts/<id>/` and reads only what its row names. Two parts run under the same account, so the account alone does not separate them. Test: `ragon-rs/supervisor/tests/service_parts.rs::a_part_cannot_read_another_parts_folder`.

How a part is confined: on Linux bubblewrap with the AppArmor profile that `ragon-admin host setup` installs today; on the Mac a Seatbelt profile, as for jobs today (`seatbelt.rs`); on Windows a restricted token and folder rights for each part **(guess: `NT SERVICE` accounts for each part, as today for `ragon-node-jobs`, may be simpler, but each is a second service and B2 wants one)**.

The supervisor asks every part the same way whether it is ready: `GET /healthz` on its own port, answered within 2 seconds. Where a program of others has no such path, its row names the path it has. *This is a proposal (SHOULD), not one of the owner's rules (C7).*

### 2.4 Containers

Containers stay where they are containers today (B18): on Linux the model server and the sidecars. On the Mac and on Windows every part is a program.

**The service account is not in the `docker` group.** Docker's own page says the group "grants root-level privileges to the user" [D2], so a service in it would have every right on the machine, and §3 would be empty words.

So a container part is started in two steps:

1. The installer writes one root-owned system unit for each container part, `ragon-part-<id>.service`, inside the slice `ragon-node.slice`. Its text is fixed: the image by its digest, the mounts, the memory limit, no more rights than today, and the container's process runs as the account `ragon`.
2. The supervisor asks systemd to start and stop these units. systemd lets an account without rights do that when a polkit rule allows `org.freedesktop.systemd1.manage-units` [D4], and tells polkit the unit and the operation [D26]. The rule names the account `ragon`, each installed container unit by its full name, with no wildcard, and `start`, `stop` and `restart`.

For the owner's words this means: the unit is a systemd system unit, the same container runs under the `ragon` user (A14), and the supervisor starts, watches and restarts it (B2). It is not a child in the sense of a process tree; no container is one today either, because Docker's own service starts it.

- **S2.9.** The service account MUST NOT be able to reach the container engine's socket. Test: `tests/test_ragon_service_account.py::test_the_service_is_refused_at_the_docker_socket`.
- **S2.10.** The account MUST be able to start, stop and restart the units of the container parts and no other unit. Test: `tests/test_ragon_service_account.py::test_the_polkit_rule_covers_only_the_parts`.
- **S2.11.** What a container part runs (image, mounts, rights, command) MUST come from root-owned files. The service may choose only among the names of models and recipes that these files list (S10.12). A launch option that is not listed is written there by `ragon-admin` with the administrator's password. Test: `tests/test_ragon_service_containers.py::test_the_service_cannot_change_what_a_container_runs`.

Docker's restart policy for these containers becomes `no`: the supervisor alone decides, as `ragon-containers.service` prepares today.

### 2.5 One status

`ragon-admin status` shows it, `ragon-admin status --json` gives it to programs, and the Admin page of the primary shows the same, with the states of its nodes. A node's own status has the lines of its few parts and names the primary; an unpaired node says how to pair (FRONTDOOR R4). Every user of the machine may read it. On a primary:

```text
Ragon service     running since 08:14, version 0.9.13
Door              ready     port 443
Model server      ready     3 sessions, 61 GB
Web search        ready
Speech            stopped   memory is short; starts again by itself
Signal            off       turn on: ragon signal setup
Remote access     ready     connected
```

- **S2.12.** The status MUST name every part of `parts.json`, with its state and, when it is not ready, the reason in one sentence. Test: `ragon-rs/supervisor/tests/service_status.rs::every_part_has_a_line_and_a_reason`.
- **S2.13.** The status MUST NOT contain a key, a user's text, a file name of a user or an address. Test: `ragon-rs/supervisor/tests/service_status.rs::the_status_holds_no_secret_and_no_content`.

## 3. The service account and its rights

### 3.1 The account

| | Linux | Mac | Windows |
|---|---|---|---|
| Name | `ragon` | `_ragon` (exists today) | `NT SERVICE\ragon-node` (exists today) |
| Kind | system account, no password, shell `nologin` | role account, no password, hidden from the sign-in window | virtual account; Windows manages it and it has no password to set [D27] |
| Made by | the installer, with `systemd-sysusers` | the installer, as today | the service manager |
| Groups | `render` and `video` for the GPU, nothing else; on a cabled pair of DGX Sparks the RDMA devices (S13.64) | its own | the one that lets it read performance counters, as today |

- **S3.1.** Nobody MUST be able to sign in with the account: not at the screen, not over SSH, not with `su` and a password. Test: `tests/test_ragon_service_account.py::test_nobody_can_sign_in_with_the_account`.
- **S3.2.** If the name `ragon` already belongs to a person or to another program on Linux, setup MUST stop before it changes anything and say so. Test: `tests/test_ragon_service_account.py::test_a_taken_name_stops_the_setup`.
- **S3.3.** Setup MUST say in plain words that it makes a hidden account and what the account may do, before it asks for the password. Test: `tests/test_ragon_service_setup.py::test_setup_says_that_it_makes_an_account`.

### 3.2 What it may do

| May | May not |
|---|---|
| read the weights | change them, except through the copying part (§5.8) |
| write its own records and logs | change its program, its definition or its rights |
| use the GPU | use the camera, the microphone or the screen |
| listen on 443 and on its loopback ports | listen on any other port of the network |
| start and stop its own container units | reach the container engine |
| ask for a job as an account that an administrator has bound (§6) | become that user, or root |
| | read a home, a repository, a keychain; use `sudo` |

- **S3.4.** The rights MUST be set by the system's own means, and a check at every start compares what is in force with this table. A right too many stops the start with one sentence. Test: `tests/test_ragon_service_account.py::test_a_right_too_many_stops_the_start`.
- **S3.5.** Once a setup, an update or an uninstall has ended, no process of Ragon MUST stay running as root or as the system account of Windows. Test: `tests/test_ragon_service_account.py::test_no_ragon_process_stays_as_root`.

How it is done on Linux: `NoNewPrivileges=yes`, so nothing the service starts can gain rights through a `setuid` program such as `sudo` [D25]; `ProtectHome=yes`, so `/home`, `/root` and `/run/user` are "inaccessible and empty" for it [D25]; `ProtectSystem=strict`, which makes the rest read-only, with the folders of §4 as the only writable ones; `CapabilityBoundingSet=` empty. `ProtectHome` knows only these three folders. So setup reads every account's home from the system's list of accounts and names each one that lies elsewhere in `InaccessiblePaths=`.

On the Mac and on Windows nothing is built on the rights that a home has by default; they differ from machine to machine. Setup puts one entry on each home folder of the machine that refuses the service account, and writes it into its record (S8.2), so that uninstall takes it away. It closes everything below, because the way there goes through that folder **(guess for both systems, measured in step N1)**. The parts of the Mac run besides under Seatbelt profiles that deny every home by its real path; the supervisor itself does not, because a program in one profile cannot start another in a second one **(guess)**.

The OS must deny the supervisor and each part access to newly created homes from creation, including while the service is running. N1 fails on a platform until this works unattended. The tests are those of S1.2 and S1.5 (§16.3); how it can be done on each system is question Q12. An open file that a person's own process hands over (S12.10) is the only thing of a home that the service ever gets.

On a Windows machine that belongs to a domain, the service shows itself on the network as the computer [D27]. A share that lets the computer in would let the service in; setup says so there, and a part without an outward row (§9) opens no share.

**Port 443 without root.** Linux: systemd opens the port and hands it over, as `ragon-door.socket` does today. Mac: launchd opens it and hands it over through the `Sockets` key, which takes a port number [D8]. Windows has no ports that only an administrator may open **(guess, to be shown by the first run)**; the installer adds the firewall rule.

**The root helper goes.** Today `ragon-node-root` runs root's steps through `sudo` for the node's user. The service cannot use `sudo`. The certificate authority's key moves into the `keys/` folder of the primary's service (A9; FRONTDOOR R37 says otherwise, question Q17). That is no loss: today any program of the node's account can already have the helper sign. The other verbs of the helper are steps of setup and are done by `ragon-admin` with the password.

**The security look** at the account's rights stays in the 3.0 programme, unless a plain serious fault shows (A20).

## 4. Folders, keys, logs

### 4.1 The folders

| | Linux | Mac | Windows |
|---|---|---|---|
| Records | `/var/lib/ragon/` | `/Library/Application Support/Ragon/` | `%ProgramData%\Ragon\` |
| Logs | `/var/log/ragon/` | `/Library/Application Support/Ragon/logs/` | `%ProgramData%\Ragon\logs\` |
| Programs | `/usr/local/lib/ragon-generations/<version>/` | the same | `%ProgramFiles%\Ragon-Generations\<version>\` |
| Sockets | `/run/ragon/` | `run/` in the records | named pipes |

The program folders are those of [UPDATE_ROLLBACK §3](./DREAMFERENCE_RAGON_UPDATE_ROLLBACK.md). The Mac and Windows record folders exist today.

| Folder | Holds | Service | Users of the machine |
|---|---|---|---|
| `models/` | weights (§12) | read; the copying part also writes (§5.8) | read |
| `models/incoming/` | a model that is being received | the copying part | no |
| `models/private/` | adapters (S12.2) | read; the copying part also writes | no |
| `node.json` | node id, name, port, the place in the cluster (primary, node or unpaired), the role of S13.10 | read, write | read |
| `keys/` | §4.2 | read, write | no |
| `parts/<id>/` | the records of one part | that part | no |
| `accounts/`, on the primary only | accounts, sign-in, bindings | the accounts part | no |
| `jobs/` | §6 | write what it asked for | each user their own |
| `logs/` | §4.3 | write | read |

"Readable by the user" (A4) is read as: weights, node name and logs are readable; what holds other people's secrets or messages is not. The accounts, the forge and a bridge's messages are records of the primary's service that belong to several people, so they are shown to each person through the door and not as files.

- **S4.1.** Every folder MUST have the owner and the rights of these tables; a start with others repairs a folder of the service and refuses one that is a link or belongs to somebody else. Test: `tests/test_ragon_service_folders.py::test_each_folder_has_its_owner_and_rights`.
- **S4.2.** A user of the machine MUST be able to read weights and logs without a password, and nothing in `keys/`, `accounts/`, `parts/` and `models/private/`. Test: `tests/test_ragon_service_folders.py::test_a_user_reads_weights_and_logs_only`.
- **S4.9.** A node MUST hold no account, no sign-in, no key of the site (neither the authority's nor the one that signs sign-ins) and no copy of the primary's records or of its backup. When a primary becomes a node, only its former users and their folders go into the archive of FRONTDOOR R5, which no part can open. Before conversion completes, move the site keys and backup copies to the administrator's off-node backup location and verify that none remain. Test: `tests/test_ragon_service_folders.py::test_a_node_holds_nothing_of_the_primary`.

### 4.2 Keys

| Key | Made | Used for |
|---|---|---|
| the machine's key and certificate | the key at setup; the certificate by the primary's authority, for a node at pairing | the TLS of the machine's one port; mutual TLS between the primary and a node |
| the door's company key and certificate (the primary only, when an administrator sets one) | the key on the primary, with a signing request for the company's authority; the certificate is brought in by the administrator | the door's TLS towards everybody but the cluster's machines (§5.11) |
| certificate authority (the primary only) | at setup | signs the certificates of its nodes |
| the peer's certificate | at pairing | on a node: who is its primary; on the primary: which nodes are its own |
| sign-in signing key (the primary only) | at setup | the accounts part |
| each part's secret (§5.7) | at every start; handed over by an inherited handle, for a container by a file in `run/`, which is in memory on Linux | loopback |
| a bridge's and the forge's own keys | by that part | in its own folder |

- **S4.3.** Keys MUST be made on the machine and be readable by the service account only. Test: `tests/test_ragon_service_folders.py::test_keys_are_made_here_and_closed`.
- **S4.8.** A key MUST NOT appear in a log, a status, a command line or an environment that another account can read. Test: `tests/test_ragon_service_folders.py::test_keys_are_never_printed`.
- **S4.4.** A part MUST get only the key it needs. Only the machine's listener and the stage of §13 read the machine's key; only the pairing step reads the authority. Test: `ragon-rs/supervisor/tests/service_parts.rs::a_part_gets_only_its_own_key`.

The backup is the primary's alone (FRONTDOOR R38). It holds the keys sealed with the backup's passphrase, as the authority's key is today. No node gets a copy of it (S4.9, question Q16).

### 4.3 Logs

One folder, one file for each part, the line format of [LOGGING](./DREAMFERENCE_LOGGING.md). `ragon-admin logs [PART] [--follow] [--since 1h]` reads them on all three systems. On Linux the lines of a container come to the same folder and no longer stay with Docker.

- **S4.5.** The folder MUST NOT grow over its cap: 1 GiB by default, at most 100 MiB for one part; the oldest file goes first. Test: `ragon-rs/supervisor/tests/service_logs.rs::the_folder_stays_under_its_cap`.
- **S4.6.** A full disk or a log that cannot be written MUST NOT stop a part. Test: `ragon-rs/supervisor/tests/service_logs.rs::a_full_disk_stops_no_part`.
- **S4.7.** No log line MUST leave the machine by itself. A peer gets states and numbers (§5.6), never lines. Test: `ragon-rs/supervisor/tests/service_logs.rs::no_log_line_is_sent_anywhere`.

## 5. The door, the node port, sign-in, discovery, the primary and its nodes

### 5.1 One port

**The door is on the primary,** at port 443 (FRONTDOOR R9). A cluster has no other: every person, client, API key, bridge and phone comes in there, and every page is there.

**A node has one port too,** the node port. It accepts only the node's own primary (FRONTDOOR R35) and has no page, no sign-in and no path for a user. FrontDoor names no number for it; by default it is 443 as well (question Q13). An unpaired node accepts nobody. The one connection that is not the primary's is the engine link between advisor stages, which does not reach the service (S13.55). It is the one exception the owner allows (2026-12-30, question Q15): the data link between advisor stages that the primary paired and keyed.

| Today on the network | Then |
|---|---|
| 443, the door of a primary | the one port of the primary |
| 8000, the model port | loopback only |
| 18200, a node's port for its primary | gone; the node port |
| 3100, the web pages | loopback; the pages are paths of 443 |
| 8888, web search | loopback; a path of 443 |
| 3200 and 2222, the forge and its SSH | loopback; HTTPS on 443 (§7.3) |
| 6167 and 8448, the Matrix homeserver | loopback; a path of 443 |
| 7611 to 7614 and 18930, the link between advisor machines | §13: enters by 443 from step E10 on |
| 22, SSH | not Ragon's. Ragon no longer needs it and does not switch it off |

Where the table says "a path of 443", it means the primary's door. On a node the web pages, search, the forge and the homeserver do not run (S1.6), so there these ports close with nothing in their place.

Each old port closes with one step; §16.2 names it. Until then the port is an exception with an end, and no proof before that end may claim that it is gone. At pairing, close legacy user-facing listeners on that node. The temporary-port table grants no extension beyond pairing for them.

mDNS, the announcement of §5.4, is multicast on UDP 5353 and is the system's own on Linux and the Mac. On Windows the supervisor answers it, as today. The overlay client sends UDP outward (§7.4) and accepts nothing new from the local network.

**On the primary itself** programs go on using `http://127.0.0.1:8000` with the same paths (A15). From the step that moves the engine behind the door (E6, E7) that is the door too: its local face, plain HTTP on loopback. The model server's own port is then a different one behind it. **A node has no local face:** it serves no client, its own `ragon` asks the primary as on any client (FRONTDOOR §1.3), and its model server answers only what comes through the node port or from the supervisor.

- **S5.1.** A scan of a primary or a node from another machine MUST find one open TCP port of Ragon, the door port as `node.json` names it, and beside it only a port that §16.2 still allows at that step, on a paired node no legacy user-facing one. Test: `tests/test_ragon_service_door.py::test_one_port_is_open_to_the_network`.
- **S5.2.** Every path that works on `127.0.0.1:8000` today MUST work there on a primary after the move, with the same answers. Test: `tests/test_ragon_service_door.py::test_the_local_port_answers_as_before`.
- **S5.3.** If another program has port 443, setup MUST stop and name the program. The door never takes another port by itself; an administrator may name one with an option, and the announcement carries it. Test: `tests/test_ragon_service_door.py::test_a_taken_port_is_named`.
- **S5.33.** On a node no program but the service MUST be able to get an answer of the model from the machine itself. Test: `tests/test_ragon_service_loopback.py::test_a_node_has_no_local_face`.

### 5.2 What the door speaks

This is the primary's door; what the node port knows is in §5.6. HTTPS with HTTP/2; HTTP/1.1 is accepted (C1). TLS 1.3, and 1.2 for programs of others. Answers stream as server-sent events. The certificate comes from the primary's authority and a client keeps it from the first contact, as today ([AUTH §6](./DREAMFERENCE_AUTH.md)); with a company's certificate §5.11 says what differs.

| Path | Goes to | Who |
|---|---|---|
| `/v1/*` | the model server of the primary or of a node, by the placement of FRONTDOOR §2.4 (§5.10) | a signed-in user, an API key |
| `/oauth/*`, `/ragon/v1/*` | accounts, the primary's facts | as today |
| `/`, `/api/*`, `/ws` | web pages | a signed-in user |
| `/admin/*` | Admin pages and their API | an admin |
| `/forge/*` | forge | a signed-in user; git with a key |
| `/search`, `/images`, `/transcribe` (new: today each has its own port) | sidecars | a signed-in user |
| `/_matrix/*` | homeserver | its own sign-in, as Matrix clients need it |
| `/hooks/*` | bridges that are called from outside | the bridge's own signature check |
| `/ragon/node/v1/*` | what a node may ask of its primary (§5.6) | a node of this cluster, by its certificate; for `pair/*` S5.24 |
| `/healthz` | the door itself | everybody (S5.24); in company-network mode from the network only with identity (§5.11) |

- **S5.4.** The door MUST offer HTTP/2 and HTTP/1.1 with the same answers, and pass each piece of a stream on at once. Test: `tests/test_ragon_service_door.py::test_both_versions_stream_the_same_answer`.
- **S5.5.** A path that is not in the table MUST get 404 from the door and reach no part. Test: `tests/test_ragon_service_door.py::test_an_unknown_path_reaches_no_part`.
- **S5.6.** Before a request is known to be allowed, the door MUST limit what it costs: size of the head, number of open connections and streams for one address, and a time limit for the handshake. Test: `tests/test_ragon_service_door.py::test_a_stranger_cannot_use_up_the_door`.

### 5.3 Sign-in at the door

Accounts are a part of the primary's service and of no other (FRONTDOOR R17, R18). The door asks it, for every path (B12). The rules of [AUTH](./DREAMFERENCE_AUTH.md) and [ENTERPRISE_AUTH](./DREAMFERENCE_ENTERPRISE_AUTH.md) stay: who may sign in, roles and keys. That a request without a sign-in is served and counted until 1.0 (AUTH §10) stays for the local face on 8000 only (S5.30); from the network the door asks everybody.

- **S5.24.** A request from the network without a sign-in, a key or a node's certificate MUST be refused, except on the paths of this list. Test: `tests/test_ragon_service_door.py::test_nobody_enters_from_the_network_without_a_sign_in`.

  | Path without a sign-in | Why | What stands in for it |
  |---|---|---|
  | the sign-in page and `/oauth/*` | somebody who signs in is not signed in yet | the rules of AUTH |
  | `/ragon/node/v1/pair/*`, only while a request is open | the new machine has no certificate yet | the compared code, the limits of S5.14 |
  | `/healthz` | a client looks whether the door is there | it answers "here" and nothing more; in company-network mode this row holds on loopback only (§5.11) |
  | `/_matrix/*`, only while that bridge is on | a Matrix app cannot carry Ragon's sign-in | the homeserver's own sign-in |
  | `/hooks/*`, only for a bridge that is on | a messenger's server cannot either | the messenger's signature, checked by the bridge |

  The door still limits what these cost (S5.6) and passes each of the last two to its one bridge and nowhere else.
- **S5.7.** The door MUST remove every identity header that comes from outside and set its own: the user, the role, or the node. Test: `tests/test_ragon_service_door.py::test_an_identity_header_from_outside_is_removed`.
- **S5.8.** A part MUST refuse a request that does not come from the door or the supervisor (§5.7). Test: `tests/test_ragon_service_door.py::test_a_part_refuses_everybody_but_the_door`.
- **S5.9.** When accounts do not answer, the door MUST refuse with 503 and one sentence. It never lets a request through unchecked. Test: `tests/test_ragon_service_door.py::test_no_accounts_means_no_entry`.

A primary sends nothing about a user to a node (FRONTDOOR R17). A node knows its primary and no user, so there is no sign-in at a node.

### 5.4 Discovery

The service announces `_ragon-node._tcp` with the same keys as today: through Avahi on Linux, through the system's own responder on the Mac, by itself on Windows. On Linux it asks Avahi over D-Bus, as the cluster's name does today; the file in `/etc/avahi/services` goes, because it belongs to root. Clients browse as now and see primaries only.

- **S5.10.** A machine MUST be found by its node id, and no program may keep an address as the way to it. A remembered address may be tried first, and counts only when the certificate that answers names the node id, or, at a door with a company's certificate, the DNS name that was asked for (§5.11). Test: `tests/test_ragon_service_discovery.py::test_a_node_with_a_new_address_is_found_by_id`.
- **S5.11.** The announcement MUST be made only while the machine's port answers, and is withdrawn when the service stops. Test: `tests/test_ragon_service_discovery.py::test_a_stopped_service_is_not_announced`.

Only primaries are shown to people (FRONTDOOR R11). A node announces itself with its place in the cluster, so that its primary finds it again at a new address; no client offers it. The off switch, `--no-advertise`, stays. The announcement carries the door port and no secret.

**With the air gap on** the service looks for nobody and connects to nobody (S9.8). The announcement stays only if advertising is enabled and company-network mode is off: it goes no further than the local link, says only that this node is here, and without it a client in a closed network would find its primary only by a DNS name (§5.11). That is a reading of B14, and part of question Q11.

### 5.5 Pairing without SSH

One command on each machine and a short code (A11, B5). No remote login, no password of the other machine, no file to copy.

1. On the new machine: `ragon-admin node request`, which setup also offers. The person picks the primary from the list or types its name. The machine connects to the primary's door and sends its node id, its public key and a certificate request.
2. Both machines show the same code. It is computed from both public keys and a fresh random number of each side, and each side has to fix its number before it sees the other's (S13.21). A machine in the middle would show two different codes.
3. An admin compares the two and approves on the primary: with `ragon-admin node approve`, on the Admin page, or in the messenger. Nothing is typed.
4. The new machine asks once whether the primary has shown the same code. Without this yes it does not accept a primary (question Q8).
5. The primary's authority signs the certificate. Both keep the other's certificate and node id, and the node keeps the authority's certificate. From now on they use mutual TLS (C4).

This is the owner's pairing of 2026-12-21 (FRONTDOOR R39): shown on both machines, compared, approved, nothing typed. New are three things: the code comes from the keys and is no longer a random text; the new machine asks too; and the last step, where the primary logs in to the node over SSH, goes. The other way of that decision, `ragon-admin node push`, installs Ragon over SSH on a machine that has nothing yet. It stays as an installer and ends in the same pairing; afterwards Ragon does not use SSH there either.

A key that no authority vouches for stays in one place: a client that meets a cluster without a company's certificate keeps the primary's certificate from its first contact (FRONTDOOR R13). That is no pairing of machines.

The stages of §13 pair by the same mechanism, which is built once (step E2). In a cluster the primary pairs them and gives each the key of its neighbour (question Q15).

- **S5.12.** Pairing MUST work with SSH switched off on both machines. Test: `tests/test_ragon_service_pairing.py::test_two_machines_pair_without_ssh`.
- **S5.13.** A certificate MUST NOT be signed before the admin has approved the request whose code comes from exactly the two public keys that are then kept. Test: `tests/test_ragon_service_pairing.py::test_a_machine_in_the_middle_changes_the_code`.
- **S5.14.** A request MUST end after 10 minutes, and at most five may wait at a time, as today. Test: `tests/test_ragon_service_pairing.py::test_an_old_request_is_dead`.
- **S5.15.** `ragon-admin node remove` MUST take the certificate back at once: the next request of that peer is refused, also on an open connection. Test: `tests/test_ragon_service_pairing.py::test_a_removed_peer_is_refused_at_once`.
- **S5.16.** A primary and a node that were paired over SSH MUST be moved to this pairing by the update without a new code, over the old pairing and once; then their key line in `authorized_keys` is removed on both. Test: `tests/test_ragon_service_pairing.py::test_an_ssh_pairing_moves_over_once`.

### 5.6 What the primary and a node may ask of each other

HTTP/2 with JSON bodies under `/ragon/node/v1/` (C2). The schema is written down in the repository, `contracts/node-control/`, one JSON Schema for each request and answer, as `contracts/admin-api/` is today. Both sides are tested against it.

| Request | Asked by | Replaces the forced command's | Safe to repeat |
|---|---|---|---|
| `GET info`, `GET status`, `GET load` | the primary | `info`, `status`, `monitor-status`, port 18200 | yes |
| `POST service/start`, `stop`, `set-model` | the primary | `start`, `stop`, `set-model`, `first-model` | yes, by request id |
| `POST parts/<id>/restart` | the primary | `monitor-restart` | no |
| `POST infer/*` | the primary | the model paths of port 18200 | yes (§5.9) |
| `POST jobs` (answered when the job is on disk, S6.16), `GET jobs/<id>`, its stream, `DELETE jobs/<id>` | the primary, for an administrator's plain job only (S6.18) | `job-*` | yes, by request id |
| `jobs/<name>.git/*` | the primary, for the files of such a job | the two git services | git's own |
| `GET models/*`, `GET chunks/*` | a node | `model-receive`, `adapter-receive` | yes (§5.8) |
| `pair/*`, only while a request is open, without a certificate (S5.24) | a new machine, at the primary | the first login over SSH | by request id |
| `POST power` | the primary | `power-*` | no |
| `POST update`: Submit the Q14 signed-release version to the local updater under the pairing consent, on the configured node port. | the primary | the update of a node over SSH | no |
| `DELETE peer` | both; the node then drops its certificate and wipes the cluster's secrets (FRONTDOOR R44) | `unpair` | yes |

What the primary asks goes to the node port; what a node asks goes to the primary's door. Two nodes ask each other nothing. The verbs `forge-*` and `night-*` of today have no successor between machines: the forge and the night's queue are on the primary, and a person reaches both through the door (§7.3, §6.4).

Whoever holds a peer's key could run a program on the other machine. That was the reason for SSH in [RAGON_NODE §13.1](./DREAMFERENCE_RAGON_NODE.md): an open "run this" address "would be remote code execution for every device on the network". The reason stays right, and mutual TLS answers it: these paths do not exist for anybody without a certificate of the primary's authority, and on a node not for anybody but its primary.

- **S5.17.** At the primary's door, every path under `/ragon/node/v1/` except `pair/*` (S5.24) MUST be refused without the certificate of one of its nodes, before the body is read. Test: `tests/test_ragon_service_peer.py::test_a_stranger_gets_nothing_from_the_peer_paths`.
- **S5.18.** A peer MUST be able to do only what the table names for its side; there is no general command, no shell and no path chosen by the caller. Test: `tests/test_ragon_service_peer.py::test_only_the_listed_requests_exist`.
- **S5.19.** A node MUST accept a request from its primary only, on every path. Everybody else, a signed-in user, an API key, another node or a browser, is refused before the body is read, with one fixed sentence that names the primary (FRONTDOOR R59). The engine link of S13.55 is no request to the node: from step E10 on, a connection that names `ragon-engine/1` is handed to the advisor stage alone, which accepts only its paired neighbour; where no stage runs it is closed (question Q15). Test: `tests/test_ragon_service_peer.py::test_a_node_obeys_only_its_primary`.
- **S5.32.** The node port MUST know no path but those that the table lets the primary ask: no page, no sign-in, no `/v1/*`, no bridge and no forge. Test: `tests/test_ragon_service_peer.py::test_a_node_has_no_path_for_a_user`.
- **S5.20.** Every request and answer MUST match its schema; an unknown field is ignored, a missing one refused. Test: `tests/test_ragon_service_peer.py::test_requests_match_the_written_schema`.

*Proposal, not an owner's rule (C7):* a release SHOULD understand the requests of the release before it, so that a cluster can be updated machine by machine.

### 5.7 Inside the machine

Parts listen on loopback and speak HTTP, as today (C5). On all three systems any account of the machine can open a loopback port, so the port alone keeps nobody out. "Ports only the service account can use" is reached like this:

1. **A secret for each part.** At every start the supervisor makes a random secret for each part and hands it over through an inherited handle. The door sends it with each request. Our own parts answer 401 without it.
2. **Programs of others** that cannot check it (web search, the forge, the speech server, the engine where it lacks this) do not listen on an open port: on Linux and the Mac they listen on a socket file in `run/`, which only the account can open, or, in a container, on a port that is published nowhere and that a small forwarder of ours, which checks the secret, stands in front of. On Windows that forwarder and a firewall rule for the program do it **(guess: whether the Windows firewall filters loopback has to be measured; `confine.rs` says today that it does not)**.

Where neither way closes the port of a part, that part is not started on that system. There is no form in which it runs with an open port.

- **S5.21.** A program of another account that calls a part's port directly MUST get no answer from the part. Test: `tests/test_ragon_service_loopback.py::test_another_account_gets_nothing_from_a_part`.
- **S5.22.** The local face on 8000 is the only loopback port that is meant for users, and only a primary has it. It MUST check every key and sign-in it is given as the door does; only a request without one is served, until 1.0 (§5.3). Test: `tests/test_ragon_service_loopback.py::test_the_local_face_checks_what_it_is_given`.
- **S5.30.** Beyond what S5.24 opens to everybody and the primary's facts under `/ragon/v1/` that are answered without a sign-in today, a request without a sign-in on the local face MUST reach only `/v1/*`, `/search`, `/images` and `/transcribe`. None of these holds anything of a person, and the request counts as nobody's. Pages, jobs, the forge, Admin and an account's own data need a sign-in there too: two people who use one machine are told apart by their sign-in and never by the machine. Test: `tests/test_ragon_service_loopback.py::test_a_nameless_local_request_gets_nothing_of_a_person`.
- **S5.31.** A part whose port cannot be closed to other accounts MUST NOT be started, and the status says why. Test: `tests/test_ragon_service_loopback.py::test_a_part_with_an_open_port_is_not_started`.

### 5.8 Copying a model

A node that needs a model asks its primary for it (C6, FRONTDOOR R40). The receiver pulls; the giver only answers. Nodes do not ask each other, because a node port accepts only the primary.

1. `GET models/<name>` gives the list: each file with its size, its hash, and its pieces in order, each by its SHA-256.
2. The receiver writes the pieces it lacks to `models/incoming/`. Each piece is asked for by its hash, `GET chunks/<hash>`, several at a time.
3. A piece whose hash is wrong is thrown away and asked for again, at most three times.
4. When all pieces are there, each whole file is hashed again and compared with the list, and the list with the model registry of the installed release. Then the folder is moved into `models/` in one step.

A stopped copy goes on where it was, because the pieces that are there are known by their hash. A new version of a model fetches only the pieces that changed. A piece is 64 MiB **(guess, to be measured in step E12)**.

The rules for the pieces and for what arrives are S12.3 and S12.20 to S12.23.

- **S5.25.** The primary MUST give only files of models in its registry, by hash, and no path of the disk. Test: `tests/test_ragon_service_model_sync.py::test_only_registered_models_are_given`.

The folder belongs to the service (A4), and one part of it, the copying part, may write there. The model server and every other part get it read-only by their confinement (S2.8).

- **S5.23.** Only the copying part and `ragon-admin` MUST be able to change `models/`. Test: `tests/test_ragon_service_model_sync.py::test_the_model_server_cannot_change_the_weights`.

### 5.9 Deadlines, cancelling, repeating

- **S5.26.** Every request between machines and between parts MUST carry the time it has left, in milliseconds, in `Ragon-Deadline`. A part that gets less than it needs refuses at once, and nobody works after the deadline. Test: `tests/test_ragon_service_reliability.py::test_nobody_works_after_the_deadline`.
- **S5.27.** A request without the header, as other programs send it, MUST get the default of its path from the door. For a model request it limits the wait and never a running answer (FRONTDOOR R30). Test: `tests/test_ragon_service_reliability.py::test_the_door_gives_a_default_deadline`.
- **S5.28.** A closed connection, or an HTTP/2 stream that is reset, MUST stop the work of that request within one second, through every hop. A job that was accepted is no longer the request's work (S6.16). Test: `tests/test_ragon_service_reliability.py::test_a_cancelled_request_stops_the_engine`.
- **S5.29.** A request MUST be repeated only when the schema marks it as safe to repeat, and then with the same `Ragon-Request-Id`. The receiver keeps ids for 10 minutes, and the id of a job as long as the job's record, and gives the first answer again. Test: `tests/test_ragon_service_reliability.py::test_a_repeated_request_is_done_once`.

A model request that a primary sends to a node is marked safe: the node computes and changes nothing. So FRONTDOOR R45 (another node takes over when one dies) stays as it is. A tool call is never repeated.

### 5.10 Which machine answers

The door decides it by the placement of FRONTDOOR §2.4, and nothing in the service decides it a second time. A conversation goes to its home. It moves only when the home is gone, or is still full when the wait of rule 2 in FRONTDOOR §2.4.2 has ended; then it goes to any machine that this placement picks, on any of the three systems (FRONTDOOR R20, R21, R69). A part that restarts, a drain and an update change where a conversation goes only through that placement.

- **S5.34.** A conversation whose home fits it and has a seat MUST go to its home, also when a machine of another platform is faster or has nothing to do. Test: `tests/test_ragon_service_door.py::test_a_conversation_goes_home_first`.

### 5.11 Inside a company's network

FrontDoor gives a cluster one name and lets a client type it (FRONTDOOR R9, R11). In a company that name is one of the company's own DNS, and four things follow. Each can be used without the others, and none changes a primary on which nobody sets it.

**Found by name.** A client takes the name that a person or the company's settings gave it. Without one it asks the DNS for the service record `_ragon-node._tcp` in the machine's own domain; the record gives name and port, and the client shows the name and asks once before it uses it, because a DNS answer proves nothing. Only then does it look at the list of §5.4. Pairing keeps a DNS name of the other side beside the node id, where there is one: the name gives the address, the certificate says who answers. A machine without a DNS name is found by the announcement only, so not across subnets, and pairing says that.

- **S5.35.** With multicast blocked, a client MUST find the primary, and a primary and its node each other, by DNS name alone. The test has this case too: With no configured name, no cached address and multicast blocked, discover the primary from the company's service record and use its advertised name and port. Test: `tests/test_ragon_service_discovery.py::test_everybody_is_found_by_dns_name_without_multicast`.

**The company's certificate.** An administrator can give the door a certificate that the company issued for its name. The key is made on the primary (S4.3), and `ragon-admin` writes the signing request. A client checks such a certificate as any program does: the chain against the certificates that its system trusts, and the name against the one that was asked for. It asks nothing at first contact and nothing when the certificate is renewed. With a company certificate configured, a client that cannot validate its chain or DNS name refuses the connection. The cluster's own machines ask the door for the primary's node id instead of its DNS name and get the authority's certificate, on the same port **(guess: that each of our programs can choose by the name that is asked for; measured in step N4)**. The status names the day on which the certificate ends from 30 days before, and the door never goes back to another one by itself. Without a company's certificate FRONTDOOR R12 and R13 hold unchanged (question Q20).

- **S5.36.** With a company's certificate set, the door MUST present it to every caller except the cluster's own machines, whose links use the authority's certificates and accept no other. Test: `tests/test_ragon_service_door.py::test_the_company_certificate_is_for_the_door_only`.

**Company-network mode.** It is a setting of each machine, off by default, made at setup or with `ragon-admin` by an administrator; the primary's status names a node that does not have it. With it on:

- the only listener of Ragon beyond loopback is the machine's one port: the door on the primary, the node port on a node. The announcement is off, and on Windows with it UDP 5353;
- at the door S5.24 says who comes in, and a key or a sign-in is asked for also while there are no nodes (FRONTDOOR OP23 leaves it optional, question Q9); at the node port the primary's certificate decides (S5.19). In company-network mode an unauthenticated health check is loopback-only. A remote health check requires identity;
- while a port of §16.2 is still open on the machine, the mode cannot be turned on, and the refusal names the port;
- a direct cable between two DGX Sparks carries TLS (question Q21).

The home default stays. The trusted network of a home means here the announcement and the trust at first contact; whether it also means a request without a key while there are no nodes is question Q9.

- **S5.37.** In company-network mode a scan of all TCP and UDP ports from another machine MUST find the machine's one port and nothing else of Ragon, and that port answers only over TLS and by the rules of S5.24 or S5.19. The test also asks for `/healthz`: refused from another machine without identity, answered with identity and on loopback; sign-in and the start of a pairing go on as S5.24 says. Test: `tests/test_ragon_service_door.py::test_company_mode_leaves_one_port_with_tls_and_identity`.

**Subnets with firewalls between them.** These are all the directions that a cluster needs. Each is one TCP port, opened from the left to the right; the answers come back on the same connection.

| From | To | Port | For |
|---|---|---|---|
| a client, a browser, a phone, another tool | the primary | the door port: configured destination port (default 443) | everything a user does |
| the primary | each node | the node port: configured destination port (default 443); question Q13 | model requests and control (§5.6) |
| each node | the primary | the door port: configured destination port (default 443) | pairing, models (§5.8), leaving the cluster |
| an advisor stage | its paired neighbour | that machine's one port: configured destination port (default 443), from step E10 on; until then the port of S13.57 | the engine link, only where an advisor is split |

Nothing goes from one node to another besides the last row, and nothing from the primary to a client. What leaves the site is in §9. SSH is in no row: each use of it between machines ends with its step in §16.2. `ragon-admin node push` (§5.5) is an installer that needs SSH; where a firewall stops it, Ragon is installed at the new machine itself. When a direction is closed, the status names the two machines and the port.

- **S5.38.** A cluster whose machines are in different subnets MUST do all its work with only the ports of this table open, by name, without multicast and without SSH. Test: `tests/test_ragon_service_peer.py::test_a_cluster_works_across_subnets_on_the_listed_ports`.

## 6. Jobs run as the paired user

### 6.1 Who the paired user is

A job is work on somebody's files, so it is never the service's (B9). Every job has one account of the machine that it runs as, and that is settled before the first job. Night Shift and benchmark runs execute on the primary. Other client work follows FRONTDOOR §2.8. A node takes one kind of job only, an administrator's plain job, which is a script with its caps that the primary sends (FRONTDOOR OP32).

| The job comes from | It runs on | It runs as |
|---|---|---|
| an administrator, through the primary (`node run`) | the named node | the account that was named on this node at pairing; by default the account of the person who ran the request here |
| a person with a Ragon account, from a web page, a phone, an automation or Night Shift | the primary | the account of the primary that is bound to that Ragon account |
| the owner's Ragon account where one person uses the primary | the primary | the account that set the primary up |
| a further Ragon account | the primary | its own account `ragon-acct-<id>`, as [AUTH §14.6](./DREAMFERENCE_AUTH.md) makes it today; it has no password and nobody signs in with it |

- **S6.1.** A job without a named account MUST be refused. It never falls back to the service account, to root or to another user. Test: `tests/test_ragon_service_jobs.py::test_a_job_without_an_account_is_refused`.
- **S6.2.** Only an administrator with the password MUST be able to bind a Ragon account or a peer to an account of the machine. Test: `tests/test_ragon_service_jobs.py::test_only_an_administrator_binds_an_account`.
- **S6.12.** A binding to root, SYSTEM or the service account MUST be refused. Test: `tests/test_ragon_service_jobs.py::test_a_binding_never_names_root_or_the_service`.
- **S6.17.** When a binding is changed or removed, the jobs that run under it MUST end, and the account that is bound next sees none of the old records. Test: `tests/test_ragon_service_jobs.py::test_a_new_binding_does_not_inherit_jobs`.
- **S6.18.** A node MUST refuse an agent run, a Night Shift task, an automation and a benchmark run, with one sentence that names the primary (FRONTDOOR R48). Test: `tests/test_ragon_service_jobs.py::test_a_node_refuses_agent_work`.

### 6.2 How a service without rights starts something as a user

The service account cannot become another user on any of the three systems, and it must not be able to. So the system does it. For each bound account the administrator's step installs one **job door**: a definition owned by root, with the account written in it. A node has one, for the account named at pairing; those for Ragon accounts exist on the primary alone.

| | Linux | Mac | Windows |
|---|---|---|---|
| Job door | `ragon-job-<uid>.socket` with `SocketUser=ragon`, `SocketMode=0600` [D25], and its service with `User=<account>` | a LaunchDaemon with `UserName` the account and a `Sockets` entry with `SockPathName`, `SockPathOwner` the number of the service account and `SockPathMode` 384, which is 0600 in the decimal form that launchd reads [D8] | a task of the Task Scheduler that runs as the account with the S4U logon, which stores no password [D28]; its rights let `NT SERVICE\ragon-node` run it, for which "file execute permission" on the task is enough [D28]. The pipe lets in this one account, and the account has rights on the job's folder |
| How the service uses it | it connects to the socket; the system starts the program as the account | the same | it runs the task; the program connects to a pipe of the service |
| Who else can | root | root | administrators and the account itself |

The program behind the door is `ragon job-run`, part of the release and owned by root. It takes only the number of a job, reads the job's record in `jobs/<account>/`, and checks it: the account is its own, the caps are not above those in the definition, the record is new. Then it starts the job in its sandbox.

*Not measured, each a* **(guess)** *until step N5 of §16:* that launchd starts a job of the system domain as a normal user who is not signed in, through a socket; that a job of an S4U task reaches the model server on loopback. Microsoft says such a task has "no access to either the network or encrypted files" [D28]; we read this as other machines that ask for the user's password, and not loopback. If it means loopback too, step N5 has failed on Windows: Windows machines take no jobs under the service until a way is found that keeps B9, and the finding goes to the owner. A shared account for jobs is not a way out (S6.14). A job there also cannot read files that Windows encrypts for the person (EFS); it says so instead of failing without a word.

On the primary a job gets the address of the model server in its environment (`DREAMFERENCE_VLLM_HOST`), so that it asks no network for one. On a node it gets none: a plain job does not ask the model, and a node serves nobody but its primary (S5.33).

- **S6.3.** The service account MUST NOT be able to start anything as a user except `ragon job-run`. Test: `tests/test_ragon_service_jobs.py::test_the_job_door_opens_for_one_program_only`.
- **S6.4.** A job MUST NOT be able to act as the service, read its folders, or use another account's job door. Test: `tests/test_ragon_service_jobs.py::test_a_job_cannot_reach_the_service`.
- **S6.14.** Where the system cannot start a job as its account with nobody signed in, the machine MUST refuse the job with one sentence. It never uses a shared account instead. Test: `tests/test_ragon_service_jobs.py::test_no_shared_account_stands_in`.

### 6.3 Caps and sandbox

- **S6.5.** Every job MUST have a memory cap, a time limit and a limit of processes; one without them is refused. The caps are in force from outside the job: on Linux in the unit (`MemoryMax`, `RuntimeMaxSec`, `TasksMax`), on the Mac by `ragon job-run`, which measures the job's memory each second as today, on Windows by a job object. Test: `tests/test_ragon_service_jobs.py::test_a_job_over_its_cap_ends`.
- **S6.6.** Every job MUST run in the sandbox of today: bubblewrap, Seatbelt or the Windows sandbox; the home hidden except for the job's own folder, no GPU, and no network when the air gap is on. Test: `tests/test_ragon_service_jobs.py::test_a_job_sees_only_its_folder`.
- **S6.16.** `POST jobs` MUST be answered only when the job's record, with its request id, is safely on disk. Before that moment a closed connection drops the request; from then on the job stands by itself. A sender that lost the answer asks again with the same id and is told the same job. Test: `tests/test_ragon_service_jobs.py::test_a_job_is_accepted_when_it_is_on_disk`.
- **S6.7.** An accepted job MUST go on when the connection of the sender ends. Test: `tests/test_ragon_service_jobs.py::test_a_job_outlives_its_sender`.
- **S6.13.** A job MUST end at its limit, at a cancel and at the service's stop. Test: `tests/test_ragon_service_jobs.py::test_a_job_ends_at_limit_cancel_and_stop`.
- **S6.8.** A person MUST see, read and cancel only their own jobs. The record carries the person's id, set by the door of the primary. Test: `tests/test_ragon_service_jobs.py::test_a_peer_sees_only_its_own_jobs`. (Today every paired key sees every job, [RAGON_NODE §11](./DREAMFERENCE_RAGON_NODE.md); this closes it.) To a node its primary is one sender. The primary sends no user's name (FRONTDOOR R17) and keeps for itself which administrator sent which job (Q7).

An agent of a person who works at the web page is started through the primary's job door. It is that user's own agent server and is sandboxed as `ragon` sandboxes its commands today, not as a node job: the person works on their own files.

[FRONTDOOR R48](./DREAMFERENCE_FRONTDOOR.md) stays: no agent run is placed on a node. What a node accepts from its primary besides model requests are the plain jobs of an administrator.

### 6.4 Night Shift and automations

The clock is in the supervisor of the primary (B13); a node has none. The night's agents, worktrees and commands are on the primary; only their model requests go to nodes, by the placement of FRONTDOOR §2.4 in its background class. At the set time it goes through the queue of each bound account and opens that account's job door; the runner, its worktrees, its `CODEX_HOME` and its report belong to that user. There is no timer per user, and nobody has to be signed in.

- **S6.9.** A night task MUST run as the user who queued it, with nobody signed in. Test: `tests/test_ragon_service_night.py::test_a_night_task_runs_as_its_user`.
- **S6.10.** The service MUST read of a user's queue only the count, the time and the size in memory, which the user's own program hands it when a task is queued or changed; it never reads a task's text. Test: `tests/test_ragon_service_night.py::test_the_clock_does_not_read_a_task`.
- **S6.15.** What the clock needs MUST be kept in `jobs/<account>/`, so that after a restart it is there before any program of the user has run. Test: `tests/test_ragon_service_night.py::test_the_clock_knows_the_queue_after_a_restart`.
- **S6.11.** All runs together MUST stay in the memory budget and under the limit of FRONTDOOR R49. Test: `tests/test_ragon_service_night.py::test_runs_wait_for_memory`.

## 7. Bridges, forge, remote access, sidecars, web pages

### 7.1 Sidecars

Web search, image search with its helper, and speech-to-text are parts of the primary (B3). A node runs none of them; a program there searches through the door like any client. On Linux they are the containers of today, on the Mac and Windows the programs of today, with §2.4 and §5.7. Which search program it is, SearXNG or our own (#5473), changes a row of `parts.json` and nothing in this document. The three LaunchDaemons of the Mac become children and their definitions go.

- **S7.1.** The sidecars MUST listen on loopback only and be reached from other machines through the door. Test: `tests/test_ragon_service_sidecars.py::test_no_sidecar_is_on_the_network`.
- **S7.2.** A client's `ragon-search` MUST use the door with its sign-in. Test: `tests/test_ragon_service_sidecars.py::test_a_client_searches_through_the_door`.

### 7.2 Messenger bridges

Each bridge is a part of its own: Signal (one for each Signal account), Matrix, Telegram, Discord and the others of `ragon chat` (B7). They run on the primary only, as [BRIDGES_ON_PRIMARY](./DREAMFERENCE_RAGON_BRIDGES_ON_PRIMARY.md) says. Nothing of a bridge runs, listens or connects until its own command turns it on.

- **S7.3.** After an install and after every update, a bridge that no command turned on MUST be off, and turning one on turns on no other. Test: `tests/test_ragon_service_bridges.py::test_each_bridge_is_off_until_its_command`.
- **S7.4.** A bridge MUST read only its own folder. Test: `tests/test_ragon_service_bridges.py::test_a_bridge_cannot_read_another_bridge`.
- **S7.5.** A bridge MUST reach the agent only through the door, as the Ragon account it is bound to (AUTH §14.1). Test: `tests/test_ragon_service_bridges.py::test_a_message_becomes_the_bound_users_turn`.

**Signal's account.** Signal has the account `ragon-signal` today so that the agent, which runs as the user, cannot read its keys ([RAGON_SIGNAL §0](./DREAMFERENCE_RAGON_SIGNAL.md)). That reason holds: the service account is not the user either. The state of `/var/lib/ragon-signal*` moves to `parts/signal-<name>/`, the account and the unit go, and the link to the phone goes on working. What the separate account gave besides, being apart from Ragon's other services, S2.8 has to give.

- **S7.6.** After the move an existing Signal link MUST work without being linked again. Test: `tests/test_ragon_service_bridges.py::test_an_existing_signal_link_survives_the_move`.

### 7.3 The forge

The forge stays Forgejo, a separate program that Ragon ships beside its own and does not link (owner, 2026-12-29T23:01Z); on Windows it is our build of it. It is a part of the primary (FRONTDOOR OP35), like the others: the supervisor starts it, on loopback, behind the door at `/forge/` (B11). Its timers (tick, backup, check) become the supervisor's clock. Its limits, its backup and its rule that private repositories never leave stay.

- **S7.7.** Clone and push MUST work over HTTPS at the door with the user's sign-in or a key, without SSH. Test: `tests/test_ragon_service_forge.py::test_clone_and_push_through_the_door`.
- **S7.8.** The forge MUST accept an identity from the door only (§5.7), and its own sign-in page is not reachable. Test: `tests/test_ragon_service_forge.py::test_the_forge_trusts_only_the_door`.
- **S7.9.** Existing repositories MUST be moved once; every branch and tag is compared before the old folder is given up; and they can be moved back for one version (§8.4). Test: `tests/test_ragon_service_forge.py::test_every_ref_is_there_after_the_move`.

An existing clone has the old address in it, `http://<node>.local:3200/...` or SSH on 2222. `ragon-admin forge remotes` prints the one git line for each repository; it changes no user's repository by itself.

No node holds a mirror or a copy of the forge (FRONTDOOR R18, R38). A forge on a machine that is or becomes a node is archived there with the former users' folders (FRONTDOOR R5) and its part does not start. The GitHub mirror uses a person's `gh` sign-in today, which the service must not read (A8). It gets a key of its own that the owner gives with one command; until then it runs as the owner's job (§6).

### 7.4 Remote access

The overlay client is a part of the primary (B8), and so are the control plane and the outgoing tunnel to the relay box. The relay box is unchanged: that tunnel is SSH from the primary outward, and it stays. "SSH no longer needed" (B5) is about the primary and its nodes.

NetBird's client can run without a network device and without rights: its netstack mode runs "the WireGuard stack to run entirely in userspace" and its rootless image "works without any privileges", good for incoming access, with outgoing connections only through its SOCKS proxy [D29]. The primary needs exactly the incoming side. So:

- **S7.10.** The overlay client MUST run as the service account without a right over the machine's network. Test: `tests/test_ragon_service_remote.py::test_the_overlay_client_has_no_network_rights`. **(guess that its incoming connections can be led to one loopback port; if not, the client keeps a device that the installer makes, and §3.2 gets one line more.)**
- **S7.11.** From outside, only the primary's door MUST be reachable; it checks such a request like any other. Test: `tests/test_ragon_service_remote.py::test_outside_traffic_meets_only_the_door`.
- **S7.12.** With the air gap on, the overlay client, the control plane and the tunnel MUST NOT run. Test: `tests/test_ragon_service_remote.py::test_the_air_gap_stops_remote_access`.
- **S7.13.** Remote access MUST be offered on the primary only (FRONTDOOR R16). Test: `tests/test_ragon_service_remote.py::test_a_node_offers_no_remote_access`.

### 7.5 Web pages and Admin

The pages are a part of the primary, behind the door (B10). A node has none: a browser that comes to one gets the one sentence of S5.19. They hold no agent and no files (S1.3). On a client `ragon web` and the desktop app are the user's programs and have their own loopback port, as today.

- **S7.14.** The Admin pages MUST be able to do only what the control socket of §8.2 lets an admin do, and a change that needs the machine's password is not done from the page. Test: `tests/test_ragon_service_web.py::test_admin_pages_cannot_change_the_service`.

## 8. Setup, control, update, moving, uninstall

### 8.1 Setup

One command, one password. `ragon-admin service install`, which the installers call, does this in order: ask "First machine" or "Add to my cluster" (FRONTDOOR R2); look and say what will happen; ask for the password once; account, folders, definitions; keys; parts; start; wait for the machine's port. For "Add to my cluster" the pairing of §5.5 follows. For the first machine it says:

```text
This makes this computer the first machine of your Ragon cluster.
It creates a hidden account "ragon" that runs the service. Nobody can sign in with it,
and it cannot read your files.
It opens one port to your network: 443.
You need your administrator password once.
```

For a node the first line is "This adds this computer to a cluster as a node." and the port's line "It opens one port to your network, 443. Only the primary can use it."

- **S8.1.** Setup MUST ask for the administrator's password once at most. Test: `tests/test_ragon_service_setup.py::test_setup_asks_for_one_password`.
- **S8.18.** Setup MUST NOT keep, log or pass on the password. Test: `tests/test_ragon_service_setup.py::test_the_password_is_not_kept`.
- **S8.2.** Setup MUST write a record of each thing before it makes it, as the Mac's install record does today, on all three systems: first `intended`, with the mark by which the thing will be known as ours (an account's number, a file's hash, a definition's name and text), and `made` afterwards. Test: `tests/test_ragon_service_setup.py::test_everything_made_is_in_the_record`.
- **S8.3.** A setup that fails or is stopped MUST leave the machine as it was, or finish when it is run again. Test: `tests/test_ragon_service_setup.py::test_a_stopped_setup_leaves_nothing_or_goes_on`.

### 8.2 Control

`ragon-admin` talks to the supervisor through a local socket, `run/control.sock`, or a named pipe. The system tells the supervisor which account is calling.

| What | Who |
|---|---|
| status, logs, version | everybody on the machine |
| start, stop, restart, a part on or off, pairing, a peer's removal, another model of the installed release's list | an administrator of the machine; no password, because the service itself does not change |
| install, update, going back, uninstall, an account's binding, a launch option that the release does not list (S2.11) | an administrator with the password, because root's files change |

"Administrator" is a member of `sudo` or `admin` on Linux, of `admin` on the Mac, of Administrators on Windows, there from an elevated window, and root everywhere. Linux has administrators that no group shows, for example by a line of their own in `sudoers`. They run `sudo ragon-admin ...`; the supervisor then sees root and does as asked. So nobody who may administer the machine is shut out, and the supervisor reads no `sudoers`.

Starting, stopping and switching a part is read as use of the service and not as a change of it, so it asks for no password (A16 asks for one "when the service changes").

- **S8.4.** The supervisor MUST take the caller's account from the system and never from the request. Test: `ragon-rs/supervisor/tests/service_control.rs::the_caller_is_who_the_system_says`.
- **S8.5.** A user who is not an administrator MUST be refused every change, with one sentence that says who can do it. Test: `ragon-rs/supervisor/tests/service_control.rs::a_plain_user_changes_nothing`.
- **S8.6.** The same `ragon-admin` commands MUST exist on all three systems. Test: `tests/test_ragon_service_control.py::test_the_commands_are_the_same_everywhere`. (On the Mac and Windows, where there is no Python, they are the launcher's.)

### 8.3 Update

`ragon update` as now (A17), with the generations and the record of [UPDATE_ROLLBACK](./DREAMFERENCE_RAGON_UPDATE_ROLLBACK.md): fetch and check the new version while the service runs; ask for the password; stop; change the record; start; ask the door and the model server; keep, or go back.

- **S8.7.** The service MUST NOT look for, fetch or install an update by itself. Test: `tests/test_ragon_service_update.py::test_the_service_never_updates_itself`.
- **S8.23.** When an administrator orders it at the primary, the nodes MUST be updated one at a time: drained, updated, tested and returned (FRONTDOOR §4.1). A node that does not answer goes back by S8.8, and the order stops there. How a node lets its primary do this is question Q14. Test: `tests/test_ragon_service_update.py::test_nodes_are_updated_one_at_a_time`.
- **S8.8.** When one of the questions below is not answered in its time after an update, the version before MUST be running again without a person doing anything, and the reason is shown. Test: `tests/test_ragon_service_update.py::test_a_silent_service_is_rolled_back`.
- **S8.9.** Running answers MUST get 30 seconds to end before a stop; then clients get an error that they may repeat. Test: `tests/test_ragon_service_update.py::test_running_answers_get_time_to_end`.
- **S8.20.** The update MUST be watched and taken back from outside the new service, by `ragon-rescue` ([UPDATE_ROLLBACK §7](./DREAMFERENCE_RAGON_UPDATE_ROLLBACK.md)): also when the new service hangs, when the window of `ragon update` is closed, and at the next start after the power went. Test: `tests/test_ragon_service_update.py::test_the_watcher_is_outside_the_service`.
- **S8.21.** When the version before does not answer the same questions either, nothing more MUST be tried by itself: the record goes to REPAIR, and `ragon-admin status`, which reads that record without the service, gives both reasons and the command that helps. Test: `tests/test_ragon_service_update.py::test_two_failures_end_in_repair`.

| What ran before the update | Question after it | Time |
|---|---|---|
| always | the door: its own version, asked on the door port. On a node: the supervisor's own version, asked at the control socket, and the node port, which has to refuse a stranger (S5.19) | 60 seconds |
| the model server was serving | one short answer of the same model | one and a half times the longest of its last five loads on this machine; with no such record 10 minutes (a choice) |
| the model server was stopped or switched off | the status says so, as before; it is not started for the question | 60 seconds |
| the machine held an advisor stage | the stage is loaded, and is serving or waiting for its neighbour. The chain is not asked, because the other machines may still have the old version | as for the model server |

The port alone is not enough and the model alone is not enough: each question that applies has to be answered. The time is taken from the clock that UPDATE_ROLLBACK §7 names for each system, which nobody can set and which goes on during sleep. Going back is asked the same questions with the same times.

### 8.4 Moving an existing machine

The first update to a version with the service moves the machine (A19). Nothing is asked but the password.

| Step | Linux | Mac | Windows |
|---|---|---|---|
| 1 look | list the units, containers, folders and ports of today; room on each disk (S12.13); stop here if anything is unclear | the daemon and the sidecars' daemons | the three services |
| 2 build the new beside the old | account, folders, definitions; nothing started | definitions; the account exists | rights; the account exists |
| 3 copy the weights, the old server still serving | §12.2 | a change of rights in the same folder | the same |
| 4 stop the old | user units and containers stopped and disabled, not deleted | daemons unloaded | services stopped |
| 5 copy the records | they are copied last, because the old way writes them until it stops. The person's process hands those in a home over as open files; the service writes its own copy, and the copy is compared. Folders of root are copied by the installer | inside the same folder | inside the same folder |
| 6 switch, start and check | one record names the new way; then the questions of S8.8, and the parts that were on | the same | the same |
| 7 commit | after the last good answer: the record says so; only now are the old weights taken away and the links set (S12.16) | the same | the same |
| 8 keep the way back | the old definitions, the old records and a list of what moved stay for one version | the same | the same |

**One record decides which way may start.** It is the record of UPDATE_ROLLBACK, in root's folder; only `ragon-rescue` writes it, by one flushed rename. What a cut leaves:

| Cut during | Serves afterwards | The next run |
|---|---|---|
| steps 1 to 3 | the old way, which never stopped | uses the weights that are already copied and checked |
| steps 4 and 5 | the old way, started again by `ragon-rescue` | uses the weights; copies the records afresh |
| step 6 | the old way; `ragon-rescue` switches back | as above. The service takes no work before the commit, so what it wrote until then holds nothing of a person and is dropped |
| step 7, after the commit | the new way | finishes the taking away |

So S8.11 and S12.14 speak of two things: who serves after a failure, which is the old way, and what a second try need not do again, which is the copying.

What moves on Linux today: `~/.config/dreamference/node-id`, node settings and pairing keys; `~/.local/share/dreamference/` with the accounts, the forge and the cluster's certificates; `/var/lib/ragon-node-root/cluster-ca`; `/var/lib/ragon-signal*`; the remote access state; the weights. Accounts, forge, the authority, Signal and remote access move into the service on a primary only; on a node the former users and their folders are archived, and the site keys and backup copies are moved off it (S4.9; for Signal and remote access question Q16). What stays with the user: `~/.ragon`, the Night Shift queue, the indexes, the mail service with its secret.

Whether a machine is a primary or a node stands in `node.json` in the service's folder. `ragon` reads that instead of `~/.config/dreamference/node-id`: on a primary it uses the local face, on a node it asks the primary, as on a client.

- **S8.10.** The move MUST keep the node id, the certificates and the pairings, and on a primary the accounts, the forge's repositories and every bridge's link. Test: `tests/test_ragon_service_move.py::test_a_moved_node_is_the_same_node`.
- **S8.11.** A move that fails or is cut at any step before its commit MUST end with the old way running as before. Test: `tests/test_ragon_service_move.py::test_a_failed_move_restores_the_old_way`.
- **S8.22.** At every moment of a move exactly one way MUST be allowed to start, the one that the record names. Test: `tests/test_ragon_service_move.py::test_a_cut_at_every_point_leaves_one_way`.
- **S8.12.** For one version, `ragon update --rollback` MUST bring the old way back with everything written since the move. The records go back as they are then, not as the copy that was put aside; a format the old version cannot read refuses the step before anything changes. Test: `tests/test_ragon_service_move.py::test_the_way_back_keeps_new_records`.
- **S8.13.** No weight MUST be downloaded by a move. Test: `tests/test_ragon_service_move.py::test_a_move_downloads_nothing`.
- **S8.14.** After the move the old network ports MUST be closed, and the notice after the update names the new address and what older clients see. Test: `tests/test_ragon_service_move.py::test_the_old_ports_are_closed_and_named`.

In a cluster the primary is moved first. It speaks to a node that has not moved yet in the old way, over SSH, until that node has moved; this is the one version in which both ways exist, and step N12 ends it.

### 8.5 Uninstall

`ragon-admin service uninstall`, one password. It removes what the record of S8.2 names and nothing else.

- **S8.15.** Uninstall MUST remove the service, the definitions, the job doors, the polkit rule, the firewall rules, the account, the folders and the logs. Test: `tests/test_ragon_service_uninstall.py::test_nothing_of_the_service_is_left`.
- **S8.16.** Weights MUST stay unless the user asks for their removal; accounts, the forge's repositories and the bridges' records are named with their size, and removed only after a yes. Test: `tests/test_ragon_service_uninstall.py::test_weights_and_peoples_data_need_a_yes`.
- **S8.17.** Setup MUST write a picture of the machine before its first change (accounts, groups, services, tasks, listening ports, firewall rules, the folders it will use). `ragon-admin service uninstall` compares at the end and sorts every difference: kept because the user said so (weights, people's data), changed by somebody else (not in our record), or left of ours. Only without the last kind it says that the machine is as before. Test: `tests/test_ragon_service_uninstall.py::test_the_machine_is_as_before`.
- **S8.19.** Uninstall MUST work from the first record of a setup on: before the service ever ran, when a thing was intended and not made, when it was made and not yet recorded as made, and a second time. A record that says `intended` is no proof that a thing is ours; one without our mark is named and left. Test: `tests/test_ragon_service_uninstall.py::test_a_half_made_setup_is_removed`.

### 8.6 Moving the primary to another machine

There is one way before 1.0 (FRONTDOOR R38): the primary's backup is restored on another machine, and one guided command leads through it. The backup holds the accounts, the folders, the settings and the certificate authority. No node has a copy of any of these, so no node can take over by itself, and nothing is replicated. A second primary on stand-by comes after 1.0 (FRONTDOOR §4.3).

The command says what it needs (the backup and its passphrase) and that the old primary has to stay off; restores; starts the door; and lists the nodes and clients that still have to accept the new machine. Each client asks its person once (FRONTDOOR R38, OP24); for the nodes see question Q18. If there is no backup, FRONTDOOR R6 holds: a fresh, empty primary, with every node paired again.

- **S8.24.** A restore that is cut or fails MUST leave the new machine without an open door and every node with its old primary. Test: `tests/test_ragon_service_restore.py::test_a_cut_restore_changes_no_node`.
- **S8.25.** A node MUST NOT become a primary without an administrator's command on it, also when its primary is gone. Test: `tests/test_ragon_service_restore.py::test_no_node_takes_over_by_itself`.

## 9. Egress audit and air gap

### 9.1 One list

`egress.json` in the release is the one list of allowed destinations. Each row has a part, a name or address, a port and the reason. A part without a row reaches nothing outside the machine. The local network counts as outside. A paired peer may be reached while the air gap is off.

| Part | Outward | With the air gap on |
|---|---|---|
| supervisor, door, accounts, web pages, model server, speech, image search over local pictures | nothing; the primary's door reaches its nodes; accounts reach the approved endpoints of a company's sign-in provider when one is set (§9.3) | nothing at all. The machine's port answers those who may come in; the primary opens no connection to a node. The provider is not asked |
| web search | search engines and pages | stopped |
| image search on the web | as today | stopped |
| Signal, Telegram, Discord and the like | the service of that messenger | stopped |
| Matrix | nothing; phones come in through the door | runs on the local network |
| forge | the GitHub mirror, when set | the mirror is stopped |
| overlay client, tunnel | the relay box | stopped |
| advisor stage | its neighbour | no connection to it |
| copying part of a node | its primary | no copying |

**What the air gap costs in a cluster.** B14 is later than FRONTDOOR R50 and decides: "opens nothing outward" has no exception for peers. On a machine whose own air gap is on:

- a primary sends no question to its nodes and answers with its own model, which a small primary then loads (S10.22);
- a node goes on answering its primary, because the primary opens that connection;
- an advisor stage does not reach the next machine, so an advisor that is split over machines rests, and a session says so (S13.15);
- no model is copied from the primary, and no job is sent to a node.

The air gap meant here is the machine's, which an administrator sets for the service. `/airgapped` in a session is about what that agent's commands may reach and stays as it is. Question Q11 asks whether paired peers should be let out again.


- **S9.1.** Every destination of every part MUST be in the one list, and no code has a list of its own. Test: `tests/test_ragon_service_egress.py::test_there_is_one_list`.
- **S9.2.** With the air gap on, the supervisor MUST stop every part with an outward row and refuse to start it, with a sentence that says why. Test: `tests/test_ragon_service_egress.py::test_the_air_gap_stops_every_outward_part`.
- **S9.3.** The state of the air gap MUST be read through the one reader of today, `ragon-rs/airgapped`. When it cannot be read, it counts as on. The machine's level is set by an administrator and kept in the service's folder; a stricter level of a user or of a repository holds for the work there, and none can loosen the machine's. Test: `ragon-rs/supervisor/tests/service_airgap.rs::an_unreadable_level_counts_as_on`.
- **S9.8.** With the air gap on, the service MUST open no connection and send no question to another machine, a paired peer included, and the status names what rests because of it. Test: `ragon-rs/supervisor/tests/service_airgap.rs::no_part_calls_a_peer`.

### 9.2 The audit

`ragon-admin audit egress` covers a session of `ragon`, as today, and with `--service` the service and every part. It needs the password, because it looks at processes of another account.

1. It restarts the service in the audited way and runs a fixed set of work: a question, a search, a picture, a recording, a page, a night task, a peer's request, a bridge that is on.
2. It sees every connection and every name lookup of every process of the service, those in containers too.
3. It compares with the one list. A part that is off must have made none.

| | Linux | Mac | Windows |
|---|---|---|---|
| How | `strace`, as today, started with the supervisor and, for a container, on its processes from the machine | the Seatbelt profile that denies and logs everything but the list ([MAC_NODE §4.6](./DREAMFERENCE_MAC_NODE.md)) | the event trace of today's `ragon audit egress`, for the whole tree |
| State | sessions built, the service not | not built | sessions built, the service not |

- **S9.4.** The audit MUST fail when any process of the service reaches a destination that is not in the list, or asks for a name that is not in it. Test: `tests/test_ragon_service_egress.py::test_an_unlisted_destination_fails_the_audit`.
- **S9.5.** The audit MUST name every part it has seen; a part that is on and was not seen makes the result "not proven", never a pass. Test: `tests/test_ragon_service_egress.py::test_an_unseen_part_is_not_a_pass`.
- **S9.6.** With the air gap on, the audit MUST fail on any connection that the service opens to another machine, a paired peer included; one that a peer opened to the door is listed and passes. Test: `tests/test_ragon_service_egress.py::test_the_air_gap_leaves_nothing_outward`.
- **S9.7.** A release MUST pass this audit on a real machine of each of the three systems. Test: `tests/test_ragon_service_egress.py::test_the_release_gate_asks_for_three_audits`.

The system's own traffic (mDNS, updates of the system, certificate checks) is outside the verdict, and the report says so, as today.

### 9.3 A proxy, and the certificates that a company trusts

In a company the way out is often a proxy, and some proxies open the TLS of what passes and close it again with a certificate of the company. A part that ignores either does not work there.

- The supervisor reads the system's proxy settings with their exceptions, and the certificates that the system trusts. It hands both to every part that has an outward row, to those in containers too, at the start and again after a change **(guess: where each system keeps the proxy for an account that nobody signs in with, and whether an automatic configuration file can be read there; measured in step N1)**. Where the system has no such setting, an administrator names the proxy with `ragon-admin`. Its password, if it has one, is a key (S4.8).
- `ragon update` and setup are no parts, but they go out too and do the same. The signature of a release is still what proves it.
- When the proxy does not answer or refuses, the part says so. It never goes round it.
- **The cluster's own links are not meant.** Loopback, and the connections between primary, nodes and stages, go direct, and no certificate of the system vouches for a machine of the cluster: only the primary's authority does, or between stages the kept key. A proxy that opens such a link breaks it, and that is right.
- The sign-in provider's own trusted certificate ([ENTERPRISE_AUTH §2](./DREAMFERENCE_ENTERPRISE_AUTH.md)) stays limited to that provider and is used beside those of the system.
- With the air gap on nothing changes: a part that is stopped reaches no proxy either.
- What cannot pass an HTTP proxy, the overlay client's UDP and the tunnel of §7.4, is question Q22.

- **S9.9.** Every connection that a part, setup or an update opens to a destination outside the cluster MUST follow the system's proxy settings and accept the certificates that the system trusts. Test: `tests/test_ragon_service_egress.py::test_every_part_goes_out_through_an_inspecting_proxy`.
- **S9.10.** The audit MUST judge a connection to the proxy by the destination that was asked of the proxy, and one whose destination it cannot see makes the result "not proven". Test: `tests/test_ragon_service_egress.py::test_the_audit_sees_through_the_proxy`.

The proxy itself and the DNS names of paired machines are rows of the one list (S9.1) that an administrator's setting fills in. The provider is a row too: Use only the exact approved provider endpoints from [ENTERPRISE_AUTH §2](./DREAMFERENCE_ENTERPRISE_AUTH.md). They join the list by the separate reviewed change of that section, and setting a provider alone opens nothing. How the audit learns the destination on each system is measured in step N11 **(guess: from the request to the proxy, which is readable when the way to the proxy is not encrypted)**.

## 10. The model server as a child

In §10 to §13 `<records>` is the records folder of §4.1.

### 10.1 What exists and what changes

| | Linux | Mac | Windows |
|---|---|---|---|
| Today | A container started by `ragon-admin server start` from the person's account (`vllm_server_manager.py`); the person's folders are mounted into it | `ragon-serve`, child of the LaunchDaemon `ai.dreamference.ragon-node` under `_ragon` (`macos_launchd.rs`) | `ragon-serve`, child of the service `ragon-node` under a virtual account (`windows_service.rs`) |
| Under the service (A13, A14, B18) | The same container image and engine arguments, started by a root-owned system unit, running inside as `ragon` | The same child; it listens on loopback only | The same child; it listens on loopback only |

The Mac and Windows nodes already have the shape that the owner chose. Linux is the large move.

### 10.2 Rules for every system

- **S10.1.** The model server MUST be a child of the one supervisor: nothing else starts, restarts or stops it. `ragon-admin server start`, `stop` and `restart` ask the supervisor. Test: `tests/test_ragon_service_model_server.py::test_every_server_command_goes_to_the_supervisor`.
- **S10.2.** It MUST run as the service account, never as root, as an administrator or as a person. Test: `tests/test_ragon_service_model_server.py::test_the_engine_process_belongs_to_the_service_account`.
- **S10.3.** It MUST listen on loopback only. On a primary the door (§5) gives the network its answers, and programs on the machine keep port 8000 with the same API (A15, B4). On a node only the primary gets an answer, through the node port (S5.19). This ends the `0.0.0.0` of the Mac and Windows engine lines. Test: `tests/test_ragon_service_model_server.py::test_the_engine_listens_on_loopback_only`.
- **S10.4.** The engine arguments MUST be those that the registry gives for the model and the machine. The move changes who starts the engine, not how it answers. Test: `tests/test_ragon_service_model_server.py::test_the_service_launch_equals_the_registry_launch`.
- **S10.5.** The child MUST report one of `waiting` (with the reason), `starting`, `serving`, `stopping`, `stopped` and `failed` (with the reason) to the one status. `serving` needs an answer of `/v1/models` that names the expected model; an open port is not enough. Test: `ragon-rs/supervisor/src/model_child.rs::serving_needs_the_expected_model`.
- **S10.6.** After an unexpected end the supervisor MUST start it again with a growing wait. Test: `ragon-rs/supervisor/src/model_child.rs::an_unexpected_end_is_followed_by_a_growing_wait`.
- **S10.18.** After 3 memory kills in a row, each within 30 minutes of a start, the supervisor MUST leave the server `failed` and name the way out. This is today's Windows rule (`host_watch.rs`, `MAX_KILLS`, `KILL_WINDOW`), now for all three systems. Test: `ragon-rs/supervisor/src/model_child.rs::three_quick_memory_kills_end_the_restarts`.
- **S10.7.** A stop MUST let running answers finish for at most 30 seconds, then end the engine, and report `stopped` only when the process is gone and its memory is free. Test: `ragon-rs/supervisor/src/model_child.rs::stopped_means_gone_and_memory_free`.
- **S10.8.** When the supervisor dies, the engine MUST die with it, so that no engine runs unwatched. Mac: `macos_guard.rs`, as today. Windows: the Job Object with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` [D1], as today. Linux: the part unit is bound to the service's unit with `BindsTo=` and `After=`, and because Docker keeps the container outside that unit's control group, the unit's own stop step ends the container by its full id. Test: `tests/test_ragon_service_model_server.py::test_the_engine_ends_with_the_supervisor`.
- **S10.9.** Every account of the machine can open a loopback port, and the owner wants the inner ports for the service only (C5). So the engine MUST refuse a request without the key that the supervisor makes anew at each start and gives to the door and the engine through files that only the service account reads. Test: `tests/test_ragon_service_model_server.py::test_another_account_gets_nothing_from_the_engine_port`.
- **S10.22.** A primary MUST run the model server as a node does (FRONTDOOR R33); one below the full hardware tier starts it only while it has no healthy node, and the status says so. No setting makes a primary a door only. Test: `ragon-rs/supervisor/src/model_child.rs::a_small_primary_loads_only_when_it_is_alone`.

### 10.3 Linux: the container without giving root away

Membership in the `docker` group is root: Docker says the group "grants root-level privileges to the user" [D2], and that whoever controls the daemon can mount any host folder into a container [D3]. The service account may not have that (A8). S2.9 closes the socket to it, and S2.10 lets it start, stop and restart the part units only. Besides:

- **S10.11.** The container MUST be started by one root-owned unit, `ragon-part-model.service`, whose text is fixed at install. It runs one root-owned launcher, `/usr/local/lib/ragon/bin/ragon-part-run model`, which starts the container and ends (`Type=oneshot`, `RemainAfterExit=yes`), so that no process of root stays (S3.5); its second verb stops the container. Test: `tests/test_ragon_service_linux_container.py::test_the_part_unit_is_the_fixed_text_and_only_root_can_write_it`.
- **S10.12.** The launcher MUST take only names from the service: a model, a recipe and a set of weights, each of which has to be in the root-owned release list. It builds the whole `docker run` line itself. An unknown name, a path, an image, a mount or a free argument is refused before Docker is called. Test: `tests/test_ragon_service_linux_container.py::test_the_launcher_refuses_everything_but_listed_names`.
- **S10.14.** The container MUST run with `--user` set to the account's numbers, all capabilities dropped and `no-new-privileges`, with `<records>/models` mounted read-only and `<records>/parts/model` writable. No folder of a person is mounted. Test: `tests/test_ragon_service_linux_container.py::test_the_container_line_has_no_home_no_root_and_read_only_weights`.
- **S10.15.** The image MUST be named by digest from the release list. Test: `tests/test_ragon_service_linux_container.py::test_the_image_is_pinned_by_digest`.
- **S10.16.** NVIDIA devices MUST be given to the container by CDI. NVIDIA documents that a container whose cgroups systemd manages can lose its GPUs at a `systemctl daemon-reload`, and names CDI as a way to prevent it [D5]. Every install and update of the service reloads units, so with today's `--gpus all` a running server can lose its GPU. Test: `tests/test_ragon_service_linux_container.py::test_the_gpu_is_passed_by_cdi`.
- **S10.17.** The container MUST have the restart policy `no`; the supervisor alone restarts it. Test: `tests/test_ragon_service_linux_container.py::test_docker_never_restarts_the_part`.

**To measure first.** Today's image runs as root inside and keeps its caches under `/root/.cache`. That it runs as an ordinary account, with the caches in `<records>/parts/model`, is a **guess** for the NVIDIA and the AMD image. If one cannot, the repair is in the image; `ragon` in the `docker` group or a root engine is not a way out. The caches keep the signature that today makes them stale (`_reset_stale_compile_cache()`), at the new place.

### 10.4 Mac and Windows

- **S10.20.** The engine MUST be a plain program from the installed release, in a folder that only root or an administrator can write, started by the supervisor after a check against the release's list of sums. Test: `ragon-rs/supervisor/src/model_child.rs::a_changed_engine_program_is_not_started`.
- **S10.21.** Setup MUST NOT make the engine depend on a signed-in person: no launchd agent, no automatic login, no per-user task. Test: `tests/test_ragon_service_model_server.py::test_setup_needs_no_signed_in_person`.

What is shown, and what is not:

| Claim | State |
|---|---|
| Mac: a boot job under a hidden account, nobody signed in, gets the GPU and nearly all of its working-set limit | Shown, macOS 27.2, short run [M1] |
| Mac: the installed node serves after a power cut, nobody signed in | Shown [M2] |
| Mac: a **long** prompt under the boot job, nobody signed in | **Open.** Programs started over ssh at the login window were ended by the GPU watchdog ("Impacting Interactivity") [M3]. Whether that also meets a boot job is not measured. Step E1 measures it before anything rests on it; question Q1 |
| Windows: the service serves after a boot, nobody signed in | Shown on an AMD node [M2]; open on an NVIDIA node |
| Linux: the container from a system unit as `ragon`, nobody signed in | Open; step E7 |

## 11. One memory budget, host safety and the start at boot

### 11.1 Why the budget is a ledger and not a limit of the system

The owner wants one budget for every child on every system (B16). No system can enforce it with one switch:

- On a DGX Spark what the engine allocates on the GPU is host memory outside every cgroup, so a memory cap on the container does not count it (`docs/dev/host-safety.md`, the freeze under `ragon-serve`).
- A container is not in the cgroup of the unit that called `docker run`. Docker puts it under `system.slice` with the systemd driver, or under the slice that `--cgroup-parent` names [D6].
- Windows Job Objects limit committed virtual memory [D7], not GPU memory.
- launchd's `ResidentSetSize` only makes the system prefer to take memory from that job [D8]; it is not a cap.

So the supervisor holds a **ledger**, and each system enforces the part of it that it can.

### 11.2 The ledger

- **S11.1.** Every child MUST have a claim before it starts: the model server's from the engine's own plan (`--plan-only`, `planned_bytes`) plus its load peak; an advisor stage's from its manifest; any other child's from the cap in its part file. A child without a claim is not started. Test: `ragon-rs/supervisor/src/ledger.rs::a_child_without_a_claim_is_not_started`.
- **S11.2.** A start MUST be refused unless both hold: the claims of everything that runs or starts, plus this one, plus the host reserve fit the machine's memory; and this claim fits what is available now above the reserve. The refusal names every line of the sum. Test: `ragon-rs/supervisor/src/ledger.rs::a_start_past_the_budget_is_refused_with_the_sum`.
- **S11.3.** The host reserve MUST be at least today's for the platform: on Linux 16 GiB beside `ragon-serve` (`RAGON_SERVE_HOST_RESERVE_MIB`) and 12 GB beside another engine (`HOST_MEMORY_RESERVE_GB`); on Windows never less than the watchdog's resume mark of 10 GiB (`host_watch.rs`); on the Mac the recipe's reserve. Test: `ragon-rs/supervisor/src/ledger.rs::the_reserve_is_never_below_todays`.
- **S11.4.** Starts MUST take turns through the ledger: two children never load on the same free memory. Test: `ragon-rs/supervisor/src/ledger.rs::two_starts_never_count_the_same_memory`.
- **S11.5.** At most one **large** child (the model server or an advisor stage) MUST run on a machine. A machine that holds a stage starts no model server and none of the parts that [advisor.md](../docs/dev/advisor.md) excludes there. Test: `ragon-rs/supervisor/src/ledger.rs::a_stage_and_a_model_server_never_run_together`.
- **S11.6.** Jobs and Night Shift work run as a person (§6) but MUST draw their cap from the same ledger. Test: `ragon-rs/supervisor/src/ledger.rs::a_job_draws_its_cap_from_the_ledger`.
- **S11.7.** The service cannot stop a person's own programs, such as the code index, which `server start` stops today. So it MUST publish `<records>/run/memory.json`, readable by everyone, with `loading`, the free budget and a time. Test: `tests/test_ragon_service_memory.py::test_the_service_publishes_its_memory_state`.
- **S11.16.** The indexers MUST pause while `memory.json` says `loading` or shows no room. Test: `tests/test_ragon_service_memory.py::test_the_indexers_pause_while_the_service_loads`.
- **S11.8.** On a machine with a separate graphics card there MUST be a second ledger for the card's memory, with the two rules named D1 and D2 in [RAGON_RTX_NODES](./DREAMFERENCE_RAGON_RTX_NODES.md) §5.2 (its numbering, not this list of sources). On an AMD machine the memory that the firmware set aside is its own line and is never counted as host memory. Test: `ragon-rs/supervisor/src/ledger.rs::card_memory_and_host_memory_are_two_budgets`.

### 11.3 What each system enforces

| | Before a load | During a load and while serving | A small child over its cap |
|---|---|---|---|
| Linux | The ledger, then the checks of `check_host_safety()`: swap, the `sysctl` values, `earlyoom` or `systemd-oomd` | Pressure from `/proc/pressure/memory`, which also offers triggers to wait on [D9], and a floor of available memory | `MemoryMax=` and `MemorySwapMax=0` on its unit [D10]; for a container `--memory` with the same `--memory-swap` |
| Mac | The ledger, then the checks of [MAC_NODE](./DREAMFERENCE_MAC_NODE.md) §4.3 | The system's memory-pressure events [D11], swap growth, a sample each second | The footprint is sampled each second; over the cap the process group is ended. A program can pass its cap between two samples; the host reserve is there for that |
| Windows | The ledger, then the resume mark | `GlobalMemoryStatusEx` every 0.5 s: under 8 GiB for 3 s is a trip, as today | A Job Object of its own with a memory limit, nested in the service's |

- **S11.10.** Both layers MUST stay on every system: a check that refuses before a load, and a watch that ends the engine during one (the host-safety rule of AGENTS.md). Test: `tests/test_ragon_service_memory.py::test_both_layers_run_on_every_system`.
- **S11.11.** A large child MUST NOT start unless the watch already runs and has read a value. Test: `ragon-rs/supervisor/src/ledger.rs::no_watch_no_load`.
- **S11.12.** On a trip the watch MUST end one child: the one that is loading; else the one that is over its claim; else the large one. It never ends a process that it did not start. Test: `ragon-rs/supervisor/src/watch.rs::a_trip_ends_one_child_in_the_fixed_order`.
- **S11.13.** On Linux the watch MUST hold, from the start of the container, a process file descriptor of the container's first process, checked against the container's full id in the cgroup name, and send `SIGKILL` through it on a trip. The engine runs as the same account, so this needs no root and no Docker. When the first process of a PID namespace ends, the kernel kills all the others [D12], and the descriptor cannot come to mean another process [D13]. This keeps the rule of `psi_watchdog.py`: never a signal to a number from a list, never a container by its name. Stopping the part unit comes second. Test: `ragon-rs/supervisor/src/watch.rs::the_kill_goes_through_the_held_descriptor`.
- **S11.14.** The supervisor MUST be the last to be ended and allocate nothing on the kill path: `OOMScoreAdjust=-900` on Linux, memory locked at start where the system allows it. Test: `ragon-rs/supervisor/src/watch.rs::the_kill_path_allocates_nothing`.
- **S11.27.** When Linux itself has to choose, it MUST take the engine before the supervisor: the values in force are read after each start, for the container too, and the engine's is the higher one. Test: `ragon-rs/supervisor/src/watch.rs::the_engine_is_taken_before_the_supervisor`.
- **S11.15.** Setup applies the host settings once, as root (today's `ragon-admin host setup`). The supervisor MUST only read them, and with an unsafe one leave the server `waiting` with the one command that repairs it. Test: `tests/test_ragon_service_memory.py::test_an_unsafe_host_leaves_the_server_waiting_with_the_command`.

That Docker's default AppArmor profile lets an ordinary process of the same account signal the container is a **guess**, measured in step E7. If it does not, S11.13 falls back to `cgroup.kill`, which kills a cgroup with everything that starts in it meanwhile [D14], opened by the root launcher and handed over as an open file.

### 11.4 The start at boot, before anybody signs in

| Order | Step | Goes on when |
|---|---|---|
| 1 | The system starts `ragon-node` (A3): `WantedBy=multi-user.target`; a LaunchDaemon with `RunAtLoad`; `SERVICE_AUTO_START`, which the service manager starts at system boot [D15] | At once; it waits for no sign-in and no network |
| 2 | The machine's port, the door or the node port, opens and answers every model request with 503, `starting`, and `Retry-After` | At once |
| 3 | The ledger enters the claims of every part that is on | At once |
| 4 | The watch reads a first value and the host check passes | Both, else `waiting` with the reason |
| 5 | The weights are there, checked by size and by the record of their hashes (S12.4) | Else `waiting` |
| 6 | The large child loads | `serving` or `failed` |
| 7 | The small children start, one after another, within their claims | After step 6, so that the load has its room |

- **S11.20.** After a restart with nobody signed in, a client on another machine that asks the primary MUST get an answer that the restarted machine computed, on each of the three systems, complete, within 180 s of the start point (§0.1) for the default model. 180 s is the limit of G1 in MAC_NODE §8, used here for all three. "Nobody signed in" holds from the start to that answer, and the run records the list of sessions all the while; a machine that signs somebody in by itself does not count. Test: `tests/test_ragon_service_boot.py::test_the_run_script_refuses_a_console_user`, and the run on machines of step E9.
- **S11.21.** A step MUST NOT wait for a person, a desktop, a user's keychain or a file in a home. Test: `tests/test_ragon_service_boot.py::test_no_start_step_needs_a_home_or_a_session`.
- **S11.22.** On Linux the service MUST name its folders with `RequiresMountsFor=`, which adds the needed mounts as requirements and orders the unit after them [D16]. Test: `tests/test_ragon_service_boot.py::test_the_unit_waits_for_its_disk`.
- **S11.26.** On Linux only the part units MUST come after `docker.service`, and not the supervisor, so that a broken Docker still leaves a door and a status. Test: `tests/test_ragon_service_boot.py::test_the_supervisor_does_not_wait_for_docker`.
- **S11.23.** A step that fails MUST be tried again with a growing wait of at most 60 s. The door stays open meanwhile. Test: `ragon-rs/supervisor/src/boot.rs::a_failed_step_is_tried_again_and_the_door_stays_open`.
- **S11.24.** The small children MUST still start when the large one is `waiting` or `failed`. Test: `ragon-rs/supervisor/src/boot.rs::small_children_start_without_a_model`.

**Encrypted disks.** A Mac with FileVault starts nothing of ours before somebody unlocks it (MAC_NODE §4.2, MN3); a Linux or Windows machine that asks for a disk password is the same. For all of them the time runs from the unlock (§0.1). "Before anyone logs in" cannot mean "before anyone unlocks the disk". That is a cold start. A planned restart is a different case: for it a Mac has `fdesetup authrestart`, whose manual warns that it reduces FileVault's protection meanwhile [D17]; the service never uses it unasked.

- **S11.25.** Setup and status MUST say when the disk waits for a person at a start. Test: `tests/test_ragon_service_boot.py::test_setup_says_when_the_disk_waits_for_a_person`.

## 12. Weights in the service folder

### 12.1 The folder

`<records>/models/` belongs to the service account (A4):

```text
models/
  sets/<name>/<revision>/manifest.json   # path, size, SHA-256 and chunk hashes of every file
  sets/<name>/<revision>/files/...       # what the engine is given
  incoming/<revision>/...                # .part files and the list of chunks that are there
  private/<name>/...                     # adapters
```

- **S12.1.** Published weights MUST be readable by every account of the machine and writable by the service account only. Test: `tests/test_ragon_service_weights.py::test_people_read_the_weights_and_only_the_service_writes`.
- **S12.2.** `private/` MUST be readable by the service account and administrators only: an adapter can hold what it learned from somebody's files. Test: `tests/test_ragon_service_weights.py::test_adapters_are_not_readable_by_everyone`.
- **S12.3.** A set MUST appear in `sets/` whole, by one rename after every file has passed its hash. The engine is never given a path in `incoming/`. Test: `tests/test_ragon_service_weights.py::test_a_set_appears_only_when_every_file_passed`.
- **S12.4.** The supervisor MUST check a set before every load by size, change time and the recorded hashes, and re-read the bytes after an update, after a move, on request and when size or time changed. A set that fails is not served. Test: `tests/test_ragon_service_weights.py::test_a_changed_weight_file_is_not_served`.
- **S12.5.** Another disk is allowed by one setting, `models_dir`, that only an administrator can change. The rules of §12 MUST hold there, and S11.22 names that disk too. Test: `tests/test_ragon_service_weights.py::test_another_models_folder_keeps_every_rule`.

### 12.2 The move from a home, once, without a download

Today a Linux node keeps weights in the person's Hugging Face cache and in `~/.cache/dreamference`. A Mac or Windows node already keeps them in `<records>`; there the move is a change of folder and rights within `<records>`.

The hard part is trust. The home belongs to a person, so any path in it can turn into a link while root looks, and a program that has a file open for writing can still change it after its owner was changed. Hence no renaming of the person's file, and no path of a home opened by root.

- **S12.10.** The person's own process (`ragon update`) MUST open each source file and hand it over as an open file; on Windows it sends the bytes through the named pipe. Neither root nor the service opens a path in a home. Test: `tests/test_ragon_service_weights_move.py::test_no_privileged_process_opens_a_path_in_a_home`.
- **S12.11.** The service MUST make a new file of its own from it: a copy-on-write clone where the file system has one (`FICLONE` on Linux, `fclonefileat` on the Mac, which takes the open file and no path; both only within one file system [D18, D19]), else a copy that is flushed to disk before it counts. Test: `tests/test_ragon_service_weights_move.py::test_the_moved_file_is_a_new_file_of_the_service`.
- **S12.12.** The hash MUST be taken from the new file and compared with the release's manifest. When a file fails, its copy is dropped, the source stays, and the move ends while the old server still serves. The message names the file and `ragon-admin model repair`, with which a person fetches that one file anew before the next try. The move itself fetches nothing (S8.13). Test: `tests/test_ragon_service_weights_move.py::test_a_damaged_file_ends_the_move_and_nothing_is_fetched`.
- **S12.13.** Before its first change the move MUST count the room on each file system that it writes to: all files that cannot be cloned there, the records, and 2 GiB for its own journal (a choice). With less it stops and names the disk and the missing amount. Test: `tests/test_ragon_service_weights_move.py::test_the_move_counts_the_room_of_each_disk`.
- **S12.24.** A write that fails later all the same, because the disk filled meanwhile, MUST be a failure of the move (S8.11) and never a finished file: the journal's room is taken before the first change, and a file counts only when it is flushed and has passed. Test: `tests/test_ragon_service_weights_move.py::test_a_disk_that_fills_in_the_middle_loses_nothing`.
- **S12.14.** The next run of a move that was cut MUST go on with the copies that have passed, with no download and no lost file. Test: `tests/test_ragon_service_weights_move.py::test_a_cut_move_goes_on_without_a_download`.
- **S12.15.** Only files that the manifest names MUST be moved. Everything else in the cache is the person's and is not touched. Test: `tests/test_ragon_service_weights_move.py::test_other_models_in_the_cache_stay`.
- **S12.16.** After the commit, and not before, the person's process deletes each old file and MUST leave a link to the new one in its place, so that other programs of the person find it. Uninstall removes those links, or puts the files back if the person keeps the weights. Test: `tests/test_ragon_service_weights_move.py::test_the_old_place_leads_to_the_new_file`.
- **S12.17.** Going back to the old way, possible for one version (A19), MUST bring the files back by the same steps in the other direction, without a download. Links alone are not enough: the old version mounts the home's cache into its container, where a link to `<records>` leads nowhere. The room in the home is counted first (S12.13); with too little nothing changes and the missing amount is named. Test: `tests/test_ragon_service_weights_move.py::test_the_way_back_restores_the_files_without_a_download`.

The old server keeps running until the new files have passed. Then it stops, the service loads, and only an answer of the service commits the move (§8.4, steps 6 and 7). If none comes, the old server starts again from its own files, which are still where they were.

So a disk without clones needs room for a second set until the commit. Moving one file at a time would save that room, but a cut in the middle would leave an old server without its files, and on another disk a deleted source frees nothing where the room is needed.

### 12.3 From the primary to a node

Section 5 has the transport (C6). The engine's part:

- **S12.20.** A manifest MUST list each file's chunks of 64 MiB with their SHA-256, and the hash of the manifest has to be in the signed release list or come from the paired primary. Test: `tests/test_ragon_service_model_sync.py::test_a_manifest_that_nobody_vouches_for_is_refused`.
- **S12.21.** A receiver MUST ask only for the chunks it lacks, check each before it counts, keep them over a restart, and check the whole file at the end. Test: `tests/test_ragon_service_model_sync.py::test_a_cut_sync_fetches_only_the_missing_chunks`.
- **S12.22.** An advisor stage's files have holes. The holes MUST be described in the manifest, not sent, and be holes again at the receiver. Test: `tests/test_ragon_service_model_sync.py::test_holes_are_described_and_not_sent`.
- **S12.23.** A sync MUST yield: one at a time, and slower while the node answers a request. Test: `tests/test_ragon_service_model_sync.py::test_a_sync_yields_to_answers`.

64 MiB is a choice, not a measurement; step E12 may change it.

## 13. The three-Mac advisor stage, the first service

### 13.1 What it is

One model is spread over three Macs, one stage each. There is no root process and no relay (A1). How the stage is started has two forms, one after the other:

| | From step E2 | From step N1 on |
|---|---|---|
| Who starts it | launchd: a system job of its own, `ai.dreamference.advisor-stage`, in `/Library/LaunchDaemons`, with `RunAtLoad` and `KeepAlive` | the supervisor, as its child (B2) |
| Account | `_ragon`, that of the installed node; setup makes it where it is missing | the same |
| Program | the stage program itself; on the first Mac its front, which starts the stage for a question | the same |
| The Mac's model server | setup unloads the job `ai.dreamference.ragon-node` and records that; `remove` loads it again | the role decides (S13.10) |
| Rules that hold | rules delivered by this step or earlier, except S13.10 to S13.12 and S13.18 | rules delivered by this step or earlier, except S13.17 and S13.19 |

The first form is A1 word for word, and it is what the measurement [M4] proposes. The second follows from B2, the later answer. The step that ends the first form is **N1**, whichever release E2 comes in. If E2 slips and N1 is in before it, the first form is never built and the stage is a child from its first day (question Q10).

The relay (`ai.dreamference.advisor-link`, `link_relay.py`, `mac_link_job.py`) never lands (A5). The run of 2026-12-30 with the relay is evidence for the model chain only, not for a start at boot, and the relay is removed from every Mac after it (A6).

**Release** (A5): 0.9.12 if steps E1 to E3 are proven before that release is ready, else 0.9.13. The stage keeps its port 7611 (`LINK_PORT`) until the link enters by the front port, which is step E10.

### 13.2 What the measurements prove, and what they leave open

Apple writes that macOS allows local network access to "Any daemon started by `launchd`", to any program running as root and to command-line tools from Terminal or SSH, and that the exception does not apply to launchd agents [D20]. It also lists that listening for and accepting incoming TCP connections needs no permission.

Measured on 2026-12-29 [M4]: one connection a second to the ssh port of another Mac over Wi-Fi, a success being the first bytes of the far side. "Good of tried", counted while the network was up:

| Who runs the program | ssh closed, macOS 26.7.3 | After a sign-out | After a restart | ssh closed, macOS 27.2.1 |
|---|---|---|---|---|
| System job, hidden account made as the installer makes `_ragon` | 52 of 52 | 35 of 35 | 18 of 18 | 30 of 30 |
| A program that this job starts | 50 of 50 | 35 of 35 | 18 of 18 | 30 of 30 |
| System job of root (control) | 51 of 51 | 35 of 35 | 18 of 18 | 30 of 30 |
| System job under the person's account (control) | 0 of 54 | 0 of 38 | 0 of 22 | 0 of 32 |
| The person's detached program (control) | 0 of 60 | 0 of 40 | ended by the restart | 0 of 36 |
| Incoming, to the hidden account's job | 20 of 20 | not measured | not measured | 20 of 20 |

Over the whole run on 26.7.3 the hidden account had 1000 good connections and 7 failures, all 7 before the network was up after the restart. The person's job had 1 good one of 1091, in the second in which the sign-in session changed. On macOS 27.3.1 only the controls were measured: the person's account as a system job got 0 of 12, root 12 of 12 [M6].

**Proven:** a system job under a hidden account, and a program that it starts, reach another Mac without root, without a relay and without a click, with ssh closed, after a sign-out and after a restart. The first row carries the stage with a job of its own, the second the stage as a child (§13.1).

**Open, all in step E1:**

- Nobody signed in. After each sign-out and after the restart the Mac signed its person in again within seconds, so no count was taken at the sign-in window.
- The hidden account on macOS 27.3.1.
- The released stage program with a model, and one connection held for hours. The test program was small and made short connections.
- A direct cable (169.254.0.0/16), Thunderbolt and IPv6.
- The macOS firewall switched on.

**Where Apple's text and the measurement differ, the measurement governs.** A launchd system job whose `UserName` is the signed-in person's account is a daemon by Apple's words and was refused. The accounts 70, 401 and 402 passed and 501 did not. Where the line lies is not documented, so an update of macOS may move it. Apple also writes that macOS keeps the state for each user account; that this is the cause is a **guess**. Hence S13.1 and S13.3.

- **S13.1.** The stage MUST run under the hidden service account, with a number from 401 to 499, never under a person's account and never as root. The range is our installer's choice; Apple promises nothing about numbers. Setup refuses to write a job with any other account. Test: `tests/test_ragon_service_mac_stage.py::test_the_stage_job_names_the_hidden_account`.
- **S13.2.** Nothing of Ragon may work around macOS's question. It MUST NOT write the settings `AllowedEthernetLocalNetworkAddresses` or `AllowedWiFiLocalNetworkAddresses`, which switch the protection off for every program [D20], nor touch the permission database, nor install a profile. If a later macOS asks for the service, setup says so, status names it, and a person answers. Test: `tests/test_ragon_service_mac_stage.py::test_nothing_writes_local_network_settings`.
- **S13.3.** Status MUST tell three cases apart: "waiting for the network" (the boot job started 8 s before the network in [M4]), "macOS refuses this Mac's service the local network" (`No route to host` for a neighbour that is announced), and "the next Mac does not answer". None of them ends the process. Test: `tests/test_ragon_service_mac_stage.py::test_the_three_reasons_for_no_neighbour_are_told_apart`.
- **S13.4.** Each start MUST try to reach the next Mac before it loads the weights. Test: `tests/test_ragon_service_mac_stage.py::test_the_neighbour_is_tried_before_the_load`.

### 13.3 The stage's own job, and later the stage as a child

- **S13.17.** Until step N1 the stage MUST be a system job of its own that starts at boot, and the job `ragon-node` is not loaded beside it. launchd starts a stage that ended again, at most every 10 seconds [D8]; the status names the last exit code and what it means. Test: `tests/test_ragon_service_mac_stage.py::test_the_stage_has_its_own_boot_job`.
- **S13.19.** With no supervisor beside it, this job MUST bring both layers of host safety itself: the check before the load, and a watch that ends the stage when memory runs short. Test: `tests/test_ragon_service_mac_stage.py::test_the_own_job_has_both_safety_layers`.
- **S13.18.** The update that brings step N1 MUST turn the own job, on Windows the stage's own service, into the role `advisor-stage` without a new setup or a new code, and take the old definition away before the child starts. Test: `ragon-rs/supervisor/src/stage_child.rs::the_own_job_becomes_the_child`.
- **S13.10.** From step N1 on (on Linux from E7 on), a node's service MUST have one role, `model-server` or `advisor-stage`, written by an administrator's command. The role decides which large child starts (S11.5), so setup no longer has to unload the node's job. Test: `ragon-rs/supervisor/src/stage_child.rs::the_role_decides_the_one_large_child`.
- **S13.11.** From step N1 on, the supervisor MUST start `ragon-mac-stage` with the options, and read its exit codes, as agreed in `tests/data/mac_stage_options.json`. Exit 64 is `failed` and is not tried again; 75 is `waiting` and is. Test: `ragon-rs/supervisor/src/stage_child.rs::the_agreed_exit_codes_have_one_meaning`.
- **S13.12.** A stage that is a child MUST start at boot from its recorded role, without a new setup, as its own job did. (With the relay design no stage ran after a restart until setup had run again.) Test: `ragon-rs/supervisor/src/stage_child.rs::a_boot_starts_the_recorded_stage`.
- **S13.13.** The Macs start in any order. A stage MUST wait for its neighbour without a limit and without giving up its loaded weights, and join again by itself after a lost link. An answer that was being computed fails at once. Test: `tests/test_ragon_service_mac_stage.py::test_stages_join_in_any_order_and_after_a_loss`.
- **S13.14.** The chain MUST count as healthy only when all three run the same program, model and split. A stage of another version is named and gets no question. Test: `tests/test_ragon_service_mac_stage.py::test_one_other_version_keeps_the_chain_unhealthy`.
- **S13.15.** When the chain gives no answer, a session MUST go on and say so in one sentence, as today. Test: `tests/test_ragon_service_mac_stage.py::test_a_silent_chain_never_stops_a_session`.
- **S13.16.** The service MUST announce the Mac while it holds a stage, so that the others find it after a restart; until step N1 the stage's own job does that. Today `mac_announcement.py` does so as the person and ends with a restart. Test: `ragon-rs/supervisor/src/stage_child.rs::a_stage_is_announced_after_a_boot`.

### 13.4 Setup: one command on each Mac and a short code

`ragon-admin advisor setup --machines A B C`, on the last stage's Mac first (A11). Each run asks for the administrator password once and needs no Remote Login on any Mac.

1. On C, setup checks memory, disk, versions and signing sums, gets the weights of its stage, puts the model server aside (§13.1), starts its stage and waits for its neighbour.
2. On B, setup finds C by its announcement. B and C show the same code, and the person says yes on both. Then B measures the link, starts its stage and waits for its own neighbour.
3. On A, setup does the same with B. C's command ends when B is paired, and B's when A is; the one on A ends with exit 0 only when the whole chain has answered one short question.

A stage knows only its neighbours, so two codes are enough.

Step E2 comes before the general move of weights (E5). It builds S12.10 to S12.12 for the files of a stage on a Mac, where the file system has clones; E5 takes that over for every system.

- **S13.20.** The code MUST have 8 digits, end with its request (S5.14), and be shown only on the screens of the two machines and to the admins who may approve: never in a log, a list of processes or an announcement. Test: `tests/test_ragon_service_pairing_code.py::test_the_code_ends_with_its_request_and_is_in_no_log`.
- **S13.21.** The code MUST be computed from both sides' long-term public keys and a random number of each side, with the beginning side sending a hash of its number first. ZRTP uses this order: it "constrains the attacker to only one guess" [D21], so a machine in the middle cannot search for keys that give the same code. Test: `tests/test_ragon_service_pairing_code.py::test_a_machine_in_the_middle_gets_one_guess`.
- **S13.22.** Each side MUST then pin the other's Ed25519 key in `<records>/keys/`, readable by the service account only (A9). From then on every connection is TLS 1.3 with both sides' keys checked (C4). Test: `tests/test_ragon_service_pairing_code.py::test_only_the_service_account_reads_the_link_keys`.
- **S13.23.** A setup that fails or is cut off MUST leave the Mac as it was: role, keys and the model server. Finished weight files stay. Test: `tests/test_ragon_service_mac_stage.py::test_a_cut_setup_puts_role_keys_and_server_back`.
- **S13.24.** `ragon-admin advisor remove` MUST delete the role and the link keys and start the model server again; `--purge` also deletes the stage's weights. A Mac whose neighbour was removed says so in status. The comparison of §8 proves that nothing else is left. Test: `tests/test_ragon_service_mac_stage.py::test_remove_leaves_the_mac_as_before`.
- **S13.25.** Setup MUST find an earlier setup in a home, with or without the relay, and take it over: weights by §12, new keys, and the relay's job and files removed. Test: `tests/test_ragon_service_mac_stage.py::test_an_earlier_setup_is_taken_over_and_its_relay_removed`.
- **S13.26.** Two setups at once MUST take turns, and a second one says which runs. Test: `tests/test_ragon_service_mac_stage.py::test_two_setups_take_turns`.

Pairing by code is the mechanism of §5.5. The advisor is its first user, so step E2 builds it once for both. It needs a hash and a random number and no new library; its review is one for security.

### 13.5 The link: chosen by measurement, measured again at every start

- **S13.30.** Setup MUST measure every way to the neighbour (Thunderbolt, cable, Wi-Fi) with the stage's own TLS connection, and take the fastest that reaches 300 Mbit/s (`MIN_MBIT_S`). One address may take 10 s, none is begun after 120 s, a round ends within 145 s: today's limits. When none passes, setup changes nothing and lists what it measured. Test: `tests/test_ragon_service_link_choice.py::test_the_fastest_way_that_passes_is_taken`.
- **S13.31.** The choice is fixed at setup (A12). What is kept MUST be the neighbour's node id, the kind of the way and its measured speed, never an address (B6). The addresses are asked for anew at each start. Test: `tests/test_ragon_service_link_choice.py::test_no_address_is_kept`.
- **S13.32.** Each start MUST measure the fixed way again. When it is gone, below 300 Mbit/s or below half of its speed at setup, the other ways are measured and the fastest that passes is taken for this run. Test: `tests/test_ragon_service_link_choice.py::test_a_slow_fixed_way_is_replaced_for_this_run`.
- **S13.33.** Status MUST then say so in one line, for example "Link to B: Wi-Fi (fall-back; set up on Thunderbolt)", until a start finds the fixed way again. Test: `tests/test_ragon_service_link_choice.py::test_a_fall_back_is_said_in_status`.
- **S13.34.** A measurement MUST NOT run while an answer is computed. Test: `tests/test_ragon_service_link_choice.py::test_no_measurement_during_an_answer`.
- **S13.35.** When no way passes, the stage MUST keep its weights, measure again with a growing wait, and be `waiting`. Test: `tests/test_ragon_service_link_choice.py::test_no_way_keeps_the_stage_waiting`.

"Half of its speed" is a choice, not a measurement.

### 13.6 Status over the stage link

- **S13.40.** Status between the Macs MUST be asked and answered over the stage link, with the pinned keys and no remote login (A10). When the link is down, the answer is "not reachable", also if another way to that Mac is open. Test: `tests/test_ragon_service_stage_status.py::test_status_starts_no_ssh`.
- **S13.41.** A status question MUST NOT disturb an answer that is being computed. A stage that accepts a `HELLO` today drops the connection it has, which is why `stage_hello.py` sends one that has to be refused. So status gets a connection of its own with the frame kinds `STATUS_ASK` and `STATUS`, answered from a snapshot by a thread that does no computing. Test: `tests/test_ragon_service_stage_status.py::test_a_question_in_the_middle_of_an_answer_changes_no_token`.
- **S13.42.** The question passes down the chain: B answers for itself and asks C. Each step MUST end within 2 s and the whole within 5 s (C7). A step without an answer makes that stage "not reachable", never "healthy". Test: `tests/test_ragon_service_stage_status.py::test_a_silent_stage_is_not_reachable_within_the_deadline`.
- **S13.43.** The answer MUST hold only: stage number, node id, state, versions, manifest hash, split, start time, the way of the link with its speed, and free memory. No prompt, no token, no path and no account name. It is given while the stage still loads too, and a key that is not pinned gets nothing but "not ready". Test: `tests/test_ragon_service_stage_status.py::test_the_answer_has_exactly_the_agreed_fields`.

### 13.7 The engine link on every platform

This is the data path of anything that is split over machines (C3): the three Macs, the pairs of DGX Sparks and of Windows nodes.

- **S13.50.** A frame MUST be a small FlatBuffers header and then the raw tensor bytes. The header holds: protocol version, kind, session, epoch, sequence, step, request id, deadline, and for each tensor its type, shape and byte count. FlatBuffers reads such a header without unpacking it [D22]. This replaces the fixed `GLMS` structure (`stage_hello.py`, `HEADER`). Test: `tests/test_ragon_service_engine_link.py::test_both_languages_read_the_same_recorded_frames`.
- **S13.51.** Before any field is used the header MUST pass its size limit (16 KiB) and the FlatBuffers verifier, and each byte count has to equal shape times type and stay below the limit agreed at the start. Anything else ends the connection. Test: `tests/test_ragon_service_engine_link.py::test_a_wrong_header_ends_the_connection_before_any_use`.
- **S13.52.** Tensor bytes MUST be received straight into the buffer that the engine computes from, with no further copy by our code. TLS still reads every byte once to decrypt it; "zero-copy" (C3) means no parsing and no copy beside that. Test: `tests/test_ragon_service_engine_link.py::test_tensor_bytes_are_received_in_place`.
- **S13.58.** On a fast way, one that setup measured at 10 Gbit/s or more (a choice), a link MUST use at least two TLS connections (C3); setup measures how many are best. On a slower way it uses one. Test: `tests/test_ragon_service_engine_link.py::test_a_fast_way_uses_several_streams`.
- **S13.53.** The connections of one link MUST have one epoch: when one is lost, the epoch ends. Test: `tests/test_ragon_service_engine_link.py::test_one_lost_stream_ends_the_epoch`.
- **S13.54.** Stages of different protocol versions MUST refuse each other by name and compute nothing. Test: `tests/test_ragon_service_engine_link.py::test_other_versions_are_refused_by_name`.
- **S13.57.** Until step E10 the link MUST stand on its temporary port (7611; a pair of DGX Sparks uses 7612 to 7614 for its variants today) with the same TLS, the same pinned keys and the same frames as afterwards, on every platform; E10 changes only the way in. Test: `tests/test_ragon_service_engine_link.py::test_the_temporary_port_asks_for_the_same_keys`.
- **S13.55.** From step E10 on, the link MUST enter by the door port only, chosen by ALPN `ragon-engine/1` (ALPN lets several protocols share one port [D23]), and nothing of a connection is used before the pinned key is checked. Ports 7611 to 7614 and 18930 are then closed. Test: `tests/test_ragon_service_engine_link.py::test_the_link_enters_by_the_front_port_only`.

  How: the door looks at the first message without taking it from the connection and hands the untouched connection to the stage, which does the TLS itself. So the door is not in the path of the data. **(guess on all three systems, Windows above all; step E10 measures it. If it fails, the door passes the bytes on, and Q4 applies.)**

- **S13.56.** A question MUST have a deadline and be cancellable at every stage. No step of an answer is ever repeated by itself; a whole question may be, with the same request id (C7). Test: `tests/test_ragon_service_engine_link.py::test_a_cancel_reaches_every_stage`.

### 13.8 RDMA for a pair of DGX Sparks

Built now, not after a comparison with TCP (C8); the user is the parallel advisor (#5117). Each QSFP port of a DGX Spark appears as two Ethernet interfaces, each with its RoCE device [D24].

- **S13.60.** The two ends MUST agree on RDMA over the link's own TLS connection, after each has checked the other's pinned key: on the temporary port (S13.57) until step E10, by the door port (S13.55) from then on. They agree on queue numbers, memory keys and the port at each end. RDMA opens no TCP or UDP socket of ours; its frames are handled by the card. Test: `tests/test_ragon_service_rdma.py::test_rdma_opens_no_listening_socket`.

**What the pairing gives here, and what it does not.** Each end knows who the other is, because they agreed over the paired TLS connection; that is C4 and it holds. The tensor bytes then travel outside that connection. We take RDMA frames as neither encrypted nor signed **(guess: we found no maker's page that says it)**, so nothing of the pairing protects them, and only the cable does. This is the one place where C8 departs from C3 and from what TLS gives; question Q2 asks the owner to confirm it.

- **S13.61.** RDMA MUST be used only on a cable that joins the two boxes directly, with an address of that link alone, and never through a switch. When setup cannot show that, the link stays on TLS. Test: `tests/test_ragon_service_rdma.py::test_without_a_direct_cable_the_link_stays_on_tls`.
- **S13.62.** Setup and status MUST say it in one line: "Direct cable: fast, not encrypted." The sentence "The link between them is always encrypted" in advisor.md changes with it. Question Q2. Test: `tests/test_ragon_service_rdma.py::test_setup_and_status_say_that_the_cable_is_not_encrypted`.
- **S13.63.** Only the buffers of the link MUST be opened to the other box, each with a key that ends with the epoch. They lie in the host's memory: on a DGX Spark "the GPUDirect RDMA technology is not supported" [D30]. Test: `tests/test_ragon_service_rdma.py::test_only_the_link_buffers_are_registered`.
- **S13.64.** The stage MUST get the card without root: the unit gives the account access to the RDMA devices and the right to lock the buffers in memory, and nothing more. The locked amount is a line of the ledger. Test: `tests/test_ragon_service_rdma.py::test_the_account_gets_the_card_and_a_bounded_lock_only`.
- **S13.65.** When the cable is missing, slow or pulled, the running answer fails, and the pair MUST go on over TLS as the sequential advisor, with the reason in status (#5117). Test: `tests/test_ragon_service_rdma.py::test_a_pulled_cable_falls_back_with_the_reason`.

RDMA works between two cabled DGX Sparks, with far less throughput than the port allows; the cause was not the cable [M5]. That is open and belongs to step E11.

## 14. What each existing rule becomes

These are the rules in force today that the service changes. A text changes **with the step that builds it**, never before: until then the old rule holds. Words in quotation marks are the file's own on the base of this document (`661ef090`). The step is that of §16.

Found with `rg -n -i "forced command|over SSH|SSH pairing|:2222|:3200|enable-linger|lingering|user unit|LaunchDaemon|trusted" AGENTS.md SECURITY.md docs specs`. A place that only tells what was measured or built in the past stays.

### 14.1 AGENTS.md

| # | Old text | New text | Step |
|---|---|---|---|
| 1 | "A second node is managed over SSH through one forced command, never an open port; jobs run in a capped, sandboxed user unit." | "A node is managed by its primary alone, through the node's one port with mutual TLS and a certificate of the primary's authority; SSH is not used. No agent work runs on a node. An administrator's plain job runs there as the account named at pairing, capped and sandboxed, never as the service." | N4, N5 |
| 2 | "A machine with `~/.config/dreamference/node-id` is a node and uses loopback" | "`node.json` in the service's folder says whether a machine is a primary or a node. A primary uses loopback; on a node `ragon` asks the primary, as on a client" | N12 |
| 3 | "pairing, jobs and model sync over SSH" (the table of folders, `node/`) | "pairing, plain jobs and model sync between the primary and its nodes, without SSH" | N4, N5, E12 |
| 4 | "Keep both layers, `check_host_safety()` before a load and the PSI watchdog during it, when touching `start_server()`" | "Keep both layers, the check before a load and the watch during it; the supervisor holds them for every part on every system" (S11.10) | E4, E7 |
| 59 | "`MemoryPressureWatchdog` kills the container on PSI pressure during one, through the fastest kill path the host can still run." | "the supervisor's watch ends one part on pressure during one, the engine through the descriptor it holds" (S11.12, S11.13) | E4, E7 |
| 5 | "runs a real `ragon exec` under strace and passes only if every connection is an allowlisted loopback port and no DNS query left" | the same for a session, and: "with `--service` it covers the service and every part, against the one list in `egress.json`" | N11 |
| 6 | "the small `ragon-signal` binary is only the daemon a system account runs" | "the small `ragon-signal` binary is only the daemon that the Ragon service runs" | N7 |
| 50 | "`server start` on a node starts them" (image search and voice) | "the supervisor of the primary starts them" (S2.2); a node has none (S1.6) | N3 |
| 51 | "`ragon-admin night run` (a user timer)" | "`ragon-admin night run`, started by the clock of the primary's service as the user who queued the task"; worktree, cap, chooser, commit, and no merge or push stay | N6 |
| 52 | "its own container, started by `server start`; the engine sits on loopback behind it" (the model gate) | "a part of the service". That it refuses every request from outside a counted run, and that `night pause` lets them through, goes with it into the door | E7 |
| 53 | "a node's advertisement in `~/.config/dreamference/node-advertise.json`" | "a node's advertisement in the service's `node.json`". The rest of that rule stays | N2, N12 |
| 54 | "the strictest of the repository's and the user's config wins" | "the strictest of the machine's, the repository's and the user's level wins" (S9.3) | N1 |
| 55 | "Docker vLLM/SGLang lifecycle, launch-arg construction, host-safety guards", "the strace-based network audit of a real `ragon` session", "The sidecars (SearXNG, the Google service, image search and its MCP tool, speech-to-text)", "the overnight queue runner, its host probes, report and timer", "the advertised service file", "Forgejo on every node", "the node's NetBird control plane" (the table of folders) | each row says that the supervisor starts and stops it, and what is left in the package; the audit's row also names the service (§9.2), and the forge's says "on the primary". The Google service stays the user's (§1.2) | E7, N11, N3, N6, N2, N8, N9 |

### 14.2 Decisions in other specs

| # | File | Old text | New text | Step |
|---|---|---|---|---|
| 7 | ORGANISATION | "a second node is managed through one forced SSH command, never an open port" | "a second node is managed through its one port by its primary alone" | N4 |
| 8 | SINGLE_ENDPOINT | "managing and using a second node goes over SSH, never an open port" | the primary does it, through the node port (§5.6); a person asks the primary for it | N4, N5, E12 |
| 9 | RAGON_NODE §4 | "What leaves loopback on the node", the table | only 443 leaves loopback, on the primary as the door and on a node for its primary alone (§5.1), each other port from its step in §16.2 on; `--no-web` closes the pages at the primary's door | N2, N3, E6, E7, N4, N7, N8, E10 |
| 10 | RAGON_NODE §5.2 | "The node side: a static Avahi service file" | the service announces itself (§5.4); the file goes | N2 |
| 11 | RAGON_NODE §5.4 | "Rejected: a front-door proxy" | reversed by the owner (FRONTDOOR, B4), on the primary only; the reasons against it are kept as failure cases: S2.3, S2.5, S8.8 | N2 |
| 12 | RAGON_NODE §13.1 | "The transport is SSH, not the open node API." | the transport is the node port with mutual TLS. The reason against an unauthenticated address stays and is S5.17 and S5.19 | N4 |
| 13 | RAGON_NODE §13.2 | "Pairing: `ragon-admin node add`" by a key and a password over SSH | §5.5 | N4 |
| 14 | RAGON_NODE §13.7 | "That holds only with lingering on." | a job is started by the system for the account; lingering is not needed (§6.2) | N5 |
| 15 | RAGON_NODE §15.1 | "Control between nodes uses the SSH pairing, not an open switch" | control uses the pairing of §5.5 | N4 |
| 16 | RAGON_NODE §15.3 | "Today every paired key sees every night task and job" | a person sees their own (S6.8), and night tasks are on the primary only | N5 |
| 17 | FRONTDOOR R36 | "The node's own service enforces this. The firewall is not changed." and "SSH stays for the admin and the primary." | the first stays on Linux and the Mac; on Windows the installer adds the rule for 443. SSH stays only as the machine's own way in for its admin; Ragon does not use it (B5; no ruling names this, §18) | N2, N4 |
| 18 | FRONTDOOR R37 | "The certificate authority's key is on the primary in a file that only root can read." | in the service's `keys/`, which only the service account and root can read (A9). Question Q17 | N1 |
| 19 | FRONTDOOR R50 | "The egress audit covers the primary only." | it covers the service on every machine (B14) | N11 |
| 56 | FRONTDOOR R50 | "With the air gap on, traffic inside the cluster stays allowed." | with the machine's air gap on, the service opens no connection, to a peer neither; it answers a peer that calls (§9.1, B14 is the later answer). Question Q11 | N4 (a primary's way to its nodes), E12, N11 |
| 57 | `docs/dev/advisor.md` | "Under air-gap `on`, `ragon advise` still asks an Advisor that setup installed on this box" | it still asks; with the machine's air gap on, an advisor that is split over machines rests and says so | N1 |
| 58 | `docs/nodes/air-gap.md` | "It does not unplug the node: downloads you start yourself, updates and [remote access](remote.md) still use the network." | that stays true of a session's level. The machine's level stops remote access and everything else that the service opens; an update that a person starts is the person's | N1, N9 |
| 20 | FRONTDOOR OP22, OP32, OP35 | "That port is the one exception to R9 until stage 2"; "Plain admin jobs stay."; "Git goes directly to the machine that hosts the forge." | the first ends as FrontDoor says, in stage 2; the second stays, sent by the primary through the node port and not over SSH; the third stays, git goes to the primary and there through the door | N3, N5, N8 |
| 60 | FRONTDOOR R12 | "The certificate comes from the primary's own authority." | stays where no company's certificate is set; where one is, the door presents that one and the authority's is for the cluster's own links (S5.36). Question Q20 | N2, N4 |
| 21 | FRONTDOOR R35 | "The node port accepts only the primary's certificate." (port 18200) | stays for every path (S5.19), with the one exception of 2026-12-30: the data link between advisor stages that the primary paired and keyed (question Q15); the number changes (question Q13) | N4 |
| 22 | RAGON_ASK §4 | "run as a systemd user unit, `ragon-web.service`" | on the primary a part of the service, on a node nothing; on a client only while the user runs it, with no start at sign-in (S1.4) | N10 |
| 23 | MAC_NODE §4.2 | "Automatic login (owner's decision, 2026-12-04)." | no sign-in is needed and setup turns none on (A3); a setting that exists stays. In force when E1 has passed; question Q1 | E1, E9 |
| 24 | MAC_NODE §4.5 | "The forced command" and "Remote Login." | not needed for Ragon; the job user goes (§6) | N4, N5 |
| 25 | MAC_NODE §4 | "Each runs as a LaunchDaemon under the role account" (the sidecars) | each is a child of the one LaunchDaemon | N3 |
| 26 | MAC_NODE §7, WINDOWS_NODE §7 | "The LAN is trusted" | not for Ragon's ports: the door checks every request (B12), and a node port accepts only the primary | N2 |
| 27 | WINDOWS_NODE §6 | "firewall rules for TCP 8000 and 3100, the forge's ports and UDP 5353" | rules for TCP 443 and UDP 5353; on a node S5.19 then lets in only the primary; each old rule goes with its port (§16.2) | N2, E6, N8 |
| 28 | PRIMARY_WATCHDOG W1 | "Install a minimal standalone native executable on the primary" | question Q5; by default its duties are the supervisor's | N1 |
| 29 | NODE_HEALTH N1 | "samples each paired node over its existing authenticated SSH forced command" | over `GET status` and `GET load` (§5.6) | N4 |
| 30 | FLEET_MONITORING §3, MONITORING §7 | "the forced command's `monitor-status`" | the same record over the front port; the monitor is a part, not a user unit | N1, N4 |
| 31 | RAGON_FORGEJO | "starts the container as a user unit, `ragon-forge.service`"; "The forge listens only where the node already advertises itself"; "copied by name over SSH to two other nodes" | a part on loopback (§7.3); HTTPS at the door, SSH for git goes; no copy goes to a node (S4.9, question Q16) | N8 |
| 32 | RAGON_SIGNAL §0 | "The bridge runs as its own system account, `ragon-signal`, not as the user." | it runs as the service account, confined to its folder (§7.2). "Not as the user" stays | N7 |
| 33 | BRIDGES_ON_PRIMARY | "`ragon-signal.service` and `ragon-signal@<name>.service` (system units), `ragon-chat.service` (user unit" | parts; the rule "primary only" stays | N7 |
| 34 | RAGON_REMOTE_ACCESS | "kept up by the user unit `ragon-remote-tunnel.service`" | a part. The tunnel, the box and its accounts stay as they are | N9 |
| 35 | RAGON_ADAPTERS | "over the same SSH forced command as the model" | with the model, from the primary through its door, into `models/private/` | E12 |
| 36 | RAGON_NIGHT_SHIFT | "`night enable` writes it on a `# Night Shift window:` line of the timer unit"; the user's timer | the clock of the primary's service (§6.4) | N6 |
| 37 | AUTH §10, MAC_NODE §7 | "a request with no credential is served and counted until 1.0" | stays on the primary's local face; from the network the door asks everybody (B12); question Q9 | N2 |
| 38 | FRONTDOOR R39 | "A node is added by the pairing decided on 2026-12-21." | stays. The code comes from the keys, the new machine asks too, and the login over SSH at the end goes (§5.5) | N4 |
| 39 | PRIMARY_WATCHDOG W10 | "The only new fleet verb across these specs is `monitor-restart <service-key>`" | `POST parts/<id>/restart` (§5.6), for the same parts and never the model | N4 |
| 40 | NODE_HEALTH §2 | "invokes only the named user units in the provisioned node service account's systemd manager" | asks the supervisor to restart a named part; there are no user units | N4 |
| 41 | RAGON_SWE_BENCH | "The gate has the engine's policy (`unless-stopped`), so the two come back together." | both are parts with the restart policy `no`; the supervisor starts them at boot (S10.17) | E7 |
| 42 | RAGON_NODE_SIDECARS | "pushes over SSH, `/forge/` through `ragon web`" | pushes over HTTPS at the door; every sidecar is a part (§7.1, §7.3) | N3, N8 |

### 14.3 Rules about the model server and the weights

| # | Old text, file | New text | Step |
|---|---|---|---|
| 43 | "a `1` written to `cgroup.kill` of the container's own cgroup", then Docker's socket, then the `docker` command (`docs/dev/host-safety.md`) | The held process descriptor first, then the part unit's stop (S11.13) | E7 |
| 44 | "`server start` stops the code index's scopes before its pre-flight" (`docs/dev/host-safety.md`) | The indexers pause by themselves on `memory.json` (S11.16) | E4 |
| 45 | "the engine on every interface, the supervisor probing it on loopback" (MAC_NODE §7) | Loopback only; the door answers the network (S10.3) | E6 |
| 46 | "The link between them is always encrypted" (`docs/dev/advisor.md`) | Always, except for the tensor bytes on a direct cable between two DGX Sparks (S13.61, Q2) | E11 |
| 47 | "Stage 1 listens on port 7611, and setup allows that program on that port on private and domain networks." Two Windows nodes: a service and an account of its own (`docs/dev/advisor.md`) | The stage is a child of `ragon-node` and starts at boot (S13.12). The service and the account go with N1, the port with E10 | N1, E10 |
| 48 | "Half 0's HTTP front opens a second port, 18930" (`docs/dev/advisor.md`) | The front port (S13.55) | E10 |
| 49 | "**Cache:** `~/.cache/huggingface/hub/`, or `$HF_HOME/hub`." (DOCKER) | `models/` of the service, moved once (§12) | E5 |

The Mac relay and the status over ssh of the three-Mac advisor are on a branch that has not landed. They are not rules in force, and the relay never lands (A5).

### 14.4 Pages that follow

Each step changes the pages that describe what it changed: `docs/dev/node.md` (from "Pairing and jobs, over SSH" on; the three Windows services `ragon-node`, `ragon-node-jobs` and `ragon-node-night` become one), `docs/dev/forge.md`, `docs/dev/remote-access.md`, `docs/dev/messengers.md`, `docs/dev/egress-audit.md`, `docs/dev/host-safety.md`, `docs/dev/admin-api-remote.md`, `docs/nodes/` (connect, sidecars, one-address, mac, windows, clusters), `docs/night-shift/manage.md` ("sudo loginctl enable-linger"), `docs/reference/admin.md`, `SECURITY.md` ("The model server listens on every interface, without a key") and the rows of `specs/README.md`.

- **S14.1.** A step MUST NOT land while a rule of this section that it replaces still stands in its old form. Test: `tests/test_ragon_service_docs.py::test_no_old_rule_is_left_after_its_step`.

### 14.5 The rules of AGENTS.md that stay

Work on the service follows them like any other work. Where the service touches one, this is how:

- **Tests never touch the real machine.** The supervisor, its control socket, the service's folders and the system's manager get stand-ins in `tests/conftest.py`, each with the step that brings it. The run scripts of §16 are not part of `tests/`.
- **Install modes.** `parts.json`, `egress.json`, the schemas and the helper definitions are in the release and found without a checkout.
- **`codex/` is not touched**, the patch cap and the build in an export stay.
- **Host control sockets** are hidden from an agent's commands only with the air gap on. That the service cannot reach Docker (S2.9) is a rule about another account and changes nothing there.
- **Sandbox results need the AppArmor profile.** A job is tested as its job door starts it, not from a shell.
- **Unattended callers name the model server.** Jobs and night tasks on the primary get its address (§6.2).
- **Models.** Launch flags, the default model and its engine, the fallback for adapters, the question to the server which model runs, and the signature of the compile cache stay (S10.4, §10.3).
- **One air-gap reader, one node locator in two equal copies.** The locator learns to read `node.json` in step N12, in both copies at once.
- **Settings.** The order of the configuration does not change. The service's own settings are those that an administrator sets with `ragon-admin`; no file of a user is read for them.
- **What is the user's stays the user's:** the indexes with their memory budget and their submodule choices, worktrees, skills, sessions and their audit, the desktop app and its egress rules.
- **Messengers** stay off until a command turns one on, and the audit names each that is on.

## 15. Threats and failure cases

| Case | Answer |
|---|---|
| **The machine and the account** | |
| A part is taken over from the network | it runs without rights of its own: §3.2; it sees its own folder only: S2.8; it cannot change what is started: S2.6, S2.11 |
| It tries to become root by the container engine | S2.9, S2.10, S10.11, S10.12 |
| It tries to become a user through a job | S6.1 to S6.4 |
| The door itself is taken over | the worst case: it holds the primary's key and sees what passes. It cannot read a home, start something as a user other than `ragon job-run`, or become root. What it can ask for as a bound user is a job in its sandbox: S6.5, S6.6 |
| A node's port is taken over | it sees the text of the requests that this node computes and nothing of who asks. There is no account, no page and no key of the authority on it: S4.9, S5.19, S5.32 |
| Another account of the machine calls a part directly | S5.21, S5.22, S10.9 |
| A user of the machine tries to change the service | S8.4, S8.5 |
| **The network** | |
| Somebody on the network sends a request without signing in | the door's rules of §5.3; S5.17; at a node S5.19 |
| Somebody pretends to be the primary or a node | mutual TLS and the certificates of the primary's authority: S5.17, S5.19; between stages S13.22 |
| Somebody stands in the middle of a pairing | the codes differ: S5.13, S13.21. The code is no secret, so listening gives nothing |
| A node is stolen or taken over | S5.15 takes its certificate back; until then it can do only what §5.6 names, and a node cannot order its primary: S5.18 |
| A false announcement on the network | it only gives an address; the certificate decides (§5.4) |
| A false DNS answer | the same: S5.10; a name that only the DNS gave is shown and confirmed once (§5.11) |
| A certificate that the company's systems trust is used to pose as the primary or a node | the cluster's machines accept the primary's authority only: S5.36, §9.3. Towards a client it works, as for every site of the company |
| Weights are changed on the way or at the giver | S12.20, S12.21 |
| A taken-over stage sends a false header | S13.51 |
| Somebody taps the RDMA link or changes its bytes | possible only on the direct cable, and there nothing of ours would notice it: S13.61, Q2 |
| **Failures of the service** | |
| A part ends again and again | §2.1, S2.4; for the model server S10.6, S10.18 |
| The supervisor hangs or is killed | S2.15, S2.3, S10.8 |
| A load would freeze the machine; two parts count the same free memory | S11.2, S11.4, S11.10 to S11.14 |
| The watch would end a stranger's process | S11.12, S11.13 |
| A person's index fills the memory during a load | S11.7, S11.16, S11.12 |
| The disk is full | S4.5, S4.6; a move counts first and stops before its first change: S12.13; if the disk fills later, the old way serves: S12.24, S8.11 |
| Port 443 belongs to another program | setup stops before a change: S5.3 |
| An update reloads systemd and the running container loses its GPU | S10.16 |
| A new version does not answer, or neither does the one before | S8.8, S8.20, S8.21 |
| The power goes during a setup, a move or a copy | S8.3, S8.11, S8.19, S8.22, S12.14, S12.21 |
| After a power cut nobody signs in | S2.5, S11.20, S6.9 |
| A person swaps a file for a link while an old machine is moved | S12.10 to S12.12, S8.10 |
| Two people use one machine, or one is unbound while a job runs | S5.30, S6.8, S6.17 |
| **The cluster** | |
| The primary is off | nodes keep running and wait; clients wait and say why (FRONTDOOR R47); no node takes its place: S8.25 |
| The primary is lost | its backup is restored on another machine: §8.6, S8.24 |
| A node dies during an answer | §5.9, FRONTDOOR R45 |
| Two versions in one cluster during an update | §8.4, §5.6, S13.14, S13.54 |
| A cable is out, or a Mac is off | S13.13 to S13.15, S13.32, S13.33 |
| A later macOS takes the local network from boot jobs | S13.2, S13.3: said, never worked around |
| A status question would end an answer | S13.41 |
| **What leaves** | |
| A part reaches an address that nobody listed | S9.1, S9.4 |
| The air gap's setting cannot be read | S9.3 |
| A log or a status gives away a prompt or a key | S2.13, S4.3, S4.7, S13.43 |

Not answered by this design: a person who is root or an administrator of the machine can read everything the service has. That is true today and stays true.

## 16. The work

In every step the failing tests come first, from the other model family; then the code; then a review by the other family, each by the strongest model of its family (A20). Each step has one run script, `runs/<issue>.sh` or `.ps1`, that sets up its own case, needs no person and ends with `RUN-RESULT`.

### 16.1 The steps

The rows stand in the order of building. **Needs** names the steps whose work the proof uses; each of them stands higher in the table. **Stand-in** names what the proof takes instead of something that is not built yet, and only that. A stand-in belongs to the run script and is never shipped. No step of the node waits for the advisor: where E1 or E2 fails or slips, the part of a proof that concerns three Macs is owed with E2, and the rest of the step lands (question Q1). "Test" names the first one that has to be red.

| Step | Work | Needs | Issue | Release | Test | Proof on a real machine | Stand-in |
|---|---|---|---|---|---|---|---|
| **First: the Mac advisor** | | | | | | | |
| E1 | What §13.2 and §10.4 leave open, above all the released stage program as a boot job with a long stream, and a long prompt with nobody signed in | none | #5437 | 0.9.12 or 0.9.13 | S13.3 | Two Macs, one on macOS 27.3.1 and one with automatic sign-in switched off: at least 17 connections for each state, one state with nobody signed in for ten minutes, the list of sessions recorded all the while | job files that the script writes and takes away |
| E2 | The stage's own system job before N1, the supervisor's stage child from N1 on (§13.1); pairing by a compared code, the choice of the link, the weights of a stage | E1 | #5437; the pairing code is shared with N4 | 0.9.12 if proven in time, else 0.9.13 | S13.17 before N1, S13.12 from N1 on; S13.21 | Three Macs with Remote Login off are set up by three commands; after a restart of all three, nobody signed in, the chain answers on the temporary port 7611. Before N1, test the standalone job and restore the node job on removal. From N1, test the supervisor's stage child, remove the role and verify the node service keeps running. Use the existing stage transport until E8. | none |
| E3 | Status over the stage link; removal, with a comparison like that of S8.17 for what E2 makes | E2 | #5437 | as E2 | S13.41 | Status during an answer: the same tokens. After `remove`: no job, key, listener or file of the stage is left. Before N1, test the standalone job and restore the node job on removal. From N1, test the supervisor's stage child, remove the role and verify the node service keeps running. Use the existing stage transport until E8. | the comparison covers the stage only, by the install record that the Mac has today; N1 widens it to the machine |
| **0.9.13** | | | | | | | |
| N1 | The account, folders, keys, logs, `parts.json`, the supervisor on Linux and its watcher on all three systems, one status; the place in the cluster and what runs there (S1.6); setup, control and uninstall of a clean machine (§8.1, §8.2, §8.5); the air gap's level (S9.2, S9.3, S9.8); the proxy and the trusted certificates handed to every part (S9.9; each part that goes out uses them from its own step on); the advisor stages that exist by then on Macs and Windows nodes become children | none; for the part on a Mac's stage E2, if it is in | #5439; the stages #5437 | 0.9.13 | S2.1 | One of each system: set up on a clean machine, restarted, nobody signed in, the status answers; a killed part comes back; a stopped supervisor is ended and comes back; uninstalled, also after a half-made setup, and the comparison is empty. A Mac with the own job of E2: updated, one stage runs, as a child | a small test program as the part; on Linux no model |
| E4 | The ledger, the watch and the order at boot | N1 | #5441 | 0.9.13 | S11.2 | One of each: a load past the budget is refused, a forced shortage ends the large child only | a test program that takes memory on command is the large child; the same proof runs with the real engines in E6 and E7 |
| E5 | The weights folder and the copying of §12.2 | N1 | #5441 | 0.9.13 | S12.10 | A Linux node of the last release: its weights copied, cut in the middle, gone on, every hash right, the old server serving all the while and again after the way back; a full disk in the middle; no byte of weights downloaded | the script gives the "answer of the service" that commits the move; the real one comes with E7 and N12 |
| N2 | The primary's door on 443 on all three systems (Mac and Windows primaries are FrontDoor's stage 2): TLS, sign-in for everything, the pages and the model's paths, the announcement; the primary found by DNS name (S5.35); the company's certificate (S5.36) | N1 | #5439 | 0.9.13 | S5.24 | One of each as a primary: a client finds it and gets an answer through 443; without a sign-in it gets none; port 3100 is closed. A node beside it shows no page and no sign-in. Of the other old ports only those that §16.2 still lists are open, and on the paired node no legacy user-facing one. Once with multicast blocked and a certificate of a test company: found by the DNS name that was given to it, no question at first contact; and once with no configured name and no cached address: found by the company's service record, at the name and port that it advertises | the model server of the last release, started in its own way, stands behind the door |
| E6 | Mac and Windows engines on loopback, under the ledger; on a primary the local face takes port 8000 | E4, E5, N2 | #5441, #5451 | 0.9.13 | S10.3 | One of each: a client gets its answer through the door only, port 8000 is closed to the network, a forced shortage ends the engine only. As a node: a program on the machine itself gets no answer. A small primary loads its model only when its node is gone | none |
| E7 | The Linux container under `ragon`, and the half of an advisor pair of DGX Sparks as a part; on a primary the local face takes port 8000 | E4, E5, N2 | #5441 | 0.9.13 | S10.12 | A DGX Spark and an AMD machine: it serves, port 8000 is closed to the network, the trip kills it, a killed supervisor leaves no container, a `daemon-reload` does not hurt it | none |
| N3 | Web search, image search and speech as parts of the primary | N2, E4 | #5442 | 0.9.13 | S7.1 | One of each: a search, a picture and a recording from a client; their old ports are closed, and on a node none of the three runs | none |
| E9 | The start with nobody signed in | E6, E7 | #5441, #5451 | 0.9.13 | S11.20 | Each of the three systems restarted at the sign-in screen, automatic sign-in off; a client on another machine asks the primary; the first answer is timed from the start point, then a long prompt; once with the network 30 seconds late, once with the disk of the weights late | none |
| E8 | The FlatBuffers frame and one TLS link for every pair, still on its temporary ports | none; for the three Macs E2 | #5452 | 0.9.13 | S13.51 | Three Macs and one pair: the recorded answers come out the same; a key that is not pinned gets nothing | a pair of DGX Sparks or Windows nodes uses the keys of today's pairing until N4 |
| E11 | RDMA for two DGX Sparks, agreed over the link of E8 | E7, E8 | #5117 | 0.9.13 | S13.61 | The cabled pair on its temporary port: RDMA is really in use and the other end is the paired one; it answers; the cable is pulled, it goes on over TLS | as E8 |
| N4 | Pairing by a compared code with a certificate of the primary's authority; the node port with mutual TLS, the requests of §5.6 and their schema; SSH pairings moved over; nodes found by DNS name, the authority's certificate for them beside the company's (S5.35, S5.36) | N2, E6, E7; the pairing code of E2, or it is built here | #5444 | 0.9.13 | S5.12, S5.19 | A primary and a node of different systems with SSH off: paired, status, model set, a question answered by the node, removed. A signed-in user, an API key, a browser and another node get nothing from the node; port 18200 is closed. Once more in two subnets with multicast blocked and a company's certificate at the door | none |
| N14 | Updates of the nodes, ordered at the primary | N4 | none yet | 0.9.13 | S8.23 | A primary and two nodes: updated one after the other while questions are answered; then a version that does not answer: that node goes back and the order stops | none |
| **0.9.14** | | | | | | | |
| N5 | Jobs as a bound account on the primary, and an administrator's plain job on a node, on three systems | N4 | #5444 | 0.9.14 | S6.1 | One of each as a primary and as a node: a job runs as the named account with nobody signed in, trips its cap, survives the sender. An agent run and a night task sent to the node are refused. Two people on the primary and two administrators with jobs on one node at the same time, with the cases of S6.8 and S6.17 | none |
| E12 | Weights from the primary to a node in chunks | E5, N4 | #5444 | 0.9.14 | S12.21 | A primary and a node, cut in the middle, over cable and Wi-Fi | none |
| N6 | The clock and Night Shift, on the primary | N5 | #5448 | 0.9.14 | S6.9 | One of each as a primary with a node: two people queue a task, restarted before the hour, nobody signed in, each one's report is there; the node computed model requests and ran no task | none |
| N7 | The bridges; Signal's account folded in | N2, N5 | #5445 | 0.9.14 | S7.3 | A primary with a linked phone: moved, a message is answered; every other bridge is off; ports 6167 and 8448 are closed | none |
| N8 | The forge behind the primary's door | N2, N5 | #5446 | 0.9.14 | S7.9 | A forge of the last release: moved, every ref compared, push and clone over HTTPS, moved back; a node that had a forge has it in its archive and runs none; ports 3200 and 2222 are closed | none |
| N9 | Remote access as a part of the primary | N2 | #5446 | 0.9.14 | S7.11 | A phone outside the network reaches the door and nothing else; with the air gap on, not even that | none |
| N10 | Pages and Admin on the primary; no start at sign-in on a client | N2, N5 | #5446 | 0.9.14 | S1.4, S7.14 | A client of each system: nothing of Ragon runs after a restart | none |
| N15 | Moving the primary: the restore on another machine and the guided command (§8.6) | N4, N7, N8 | none yet | 0.9.14 | S8.24 | A primary with a node and a client is restored on a second machine, once with a cut in the middle: accounts, forge and a bridge's link are there, the node and the client accept it once, and no node held a copy before or after | none |
| E10 | The engine link through the front port | N2, E8, E11; for the three Macs E2 | #5478 | 0.9.14 | S13.55 | Three Macs and a cabled pair: ports 7611 to 7614 and 18930 are closed, the chain and the pair answer | none |
| N11 | The audit of the service against the one list, also behind a proxy (S9.10) | N3, E12, N6, N7, N8, N9, N10, E10 | #5450 | 0.9.14 | S9.4 | The audit with every part on, and again with the air gap on, on one of each; once behind an inspecting proxy with a certificate of its own, with every other way out closed (S9.9). Behind the proxy: Enable every compatible part. Attempt remote access too and verify its stated refusal and zero direct traffic. | none |
| N12 | The move of existing machines as a whole, the way back, uninstall of a moved machine; company-network mode (S5.37) and the whole cluster across subnets (S5.38), because only here the last old port and the last use of SSH are gone | E9, N11 | #5449 | 0.9.14 | S8.11 | A primary and a node of the last release of each system, the primary with its parts on: moved, with a cut at each step of §8.4, used, moved back with the new records, moved again; an update whose new version does not answer; uninstalled, and the comparison is empty. A primary and a node in two subnets, only the ports of §5.11 open, the mode on: a scan of each, then a job, a model copy and an update | none |
| **1.0** | | | | | | | |
| N13 | The gate: a program lists every listening port and every Ragon process of a primary and of a node | N12 | #5432 | 1.0 | S16.1 | Every platform after a power cut: one service, one port, nothing left in §16.2, one door in the cluster | none |

The first count of all ports of a machine is N12's, because only then the last old listener is gone. Every step before it counts its own ports (S16.2).

### 16.2 What is temporary, and which step ends it

| Temporary | Why it is there | Ended by |
|---|---|---|
| The stage's own job `ai.dreamference.advisor-stage`, with the node's job unloaded beside it; on Windows the stage's own service and account | the supervisor does not run a stage yet | N1 |
| The half of an advisor pair on a DGX Spark, started in today's way | the Linux service has no engine yet | E7 |
| Port 3100 open to the network | today's pages | N2 |
| Port 8000 open to the network | today's engines and the container listen there | E6 on the Mac and Windows, E7 on Linux |
| The model server of the last release behind the new door | the engine is not a part yet | E6, E7 |
| Port 8888 and the ports of image search and speech open to the network | today's sidecars, on a node only until it is paired | N3 |
| Port 18200 | FrontDoor's node port of 0.9.12 | N4 |
| SSH between machines, with the forced command and the job account | pairing and control; updates of nodes; jobs; models; night tasks; the forge | N4; N14; N5; E12; N6; N8. In a cluster that is being updated the last use ends with N12 |
| The Windows services `ragon-node-jobs` and `ragon-node-night` | jobs and night tasks of today | N5, N6 |
| Ports 6167 and 8448 | the Matrix homeserver of today | N7 |
| Ports 3200 and 2222 | the forge of today | N8 |
| Ports 7611 to 7614 and 18930 | the engine link before it enters by the door | E10 |
| The switch `[features] ragon_service` | on Linux the service is not yet for everybody | N12 |

- **S16.2.** A step MUST NOT land while a port, a job or a path that this table gives to it is still there, or opens a network listener other than the configured door, the discovery exception of S16.1, or a temporary listener allowed at that step. Test: `tests/test_ragon_service_gate.py::test_each_step_ends_what_the_table_gives_it`.

### 16.3 Cases in which a test has to be red

A test that only sees the good case proves little. These rules need more than one bad case; the test of each has to be red in every one of them, one at a time.

| Rule | Red when |
|---|---|
| S1.2, S1.5, S2.8 | one identity gets in: the supervisor, or a single part; by a home's path, a link, a home in an unusual place, a second mount, a home created after the service has started |
| S5.1 | a paired node still has a legacy user-facing listener open, also one that §16.2 lists |
| S1.6, S4.9 | a node starts the pages, the accounts, a bridge, the forge, a sidecar or remote access; it holds an account, the authority's key or a backup: after pairing, after an update, and after a primary has become a node; a key of the site or a backup lies in the archive |
| S2.2 | a part is not limited, or not restarted, or not stopped, or was started by another part |
| S2.3 | a killed supervisor leaves a program, or a container; a stop cuts a running answer before 30 seconds; a stop takes longer than 60. After supervisor death, fail if any part, including an indirect container, remains at the 30-second deadline. |
| S2.6 | the service account can change the program; the definition; a folder above either |
| S5.19, S5.32, S5.33 | a signed-in user, an API key, an administrator's browser, another node, an unpaired machine or a program on the node itself gets more than the one sentence; the stage's paired neighbour gets anything but the engine link, or somebody else gets the link; a primary that is not this node's own gets in; a removed one still does |
| S5.34 | a conversation moves while its home has a seat; it moves before the wait has ended; it does not move when the home is gone |
| S5.35, S5.38 | multicast gets through in the test; an address was kept from before; one direction of the table is closed and nothing says so; one more port, or SSH, was open and used; with no configured name the service record is not asked, or its name or its port is not used |
| S5.36 | a client gets the authority's certificate; a node gets the company's, or accepts it from a false primary; an ended certificate is replaced by another one without an administrator; a client that cannot validate the chain or the DNS name connects, or offers to trust the certificate instead, outside the one question of Q20 |
| S5.37 | one listener more, TCP or UDP; the port answers without TLS; the primary has no nodes and serves without a key; the mode goes on while an old port is open; `/healthz` answers another machine without identity; the sign-in page, or pairing while a request is open, is refused |
| S5.30, S6.8, S6.17 | a second person, a second administrator with a job on the same node, or a newly bound account reads a job; sees it in the list; cancels it. Both jobs run at the same time |
| S6.5 | one limit is missing: memory, time, number of processes |
| S6.18 | one of the four kinds is accepted; it is accepted because the primary itself sent it |
| S6.6 | the job sees the home; the GPU; the network with the air gap on; another job's folder |
| S8.2 | the power goes after `intended` and before the thing; after the thing and before `made`; at both, setup goes on and uninstall cleans up |
| S8.8, S8.20, S8.21 | only the door is silent; only the model is silent; the new service hangs without ending; the power goes while it goes back; the version before is silent too; a model that was stopped before the update is started or missed |
| S8.11, S8.22, S12.14 | a cut in copying, in checking, at the switch, before the first answer, in taking the old files away, in setting the links: two ways can start, or none, or a file is lost |
| S8.17, S8.19 | a thing of ours is left; an account or a right that was there before is gone; a change by somebody else is called ours; a link leads nowhere; a second run fails |
| S9.6 | the door, a stage, the copying part or a job sender opens a connection to a peer; and it has to stay green when a peer opens one |
| S9.9 | one part, one container, setup or the update goes direct, or refuses the proxy's certificate; a part goes round a proxy that is down; a link of the cluster goes to the proxy, or accepts a certificate of the system; remote access that cannot pass the proxy sends anything directly, or does not say why it is stopped |
| S10.21, S11.20 | somebody is signed in at any time before the answer; the machine only answers the status; the answer comes after 180 seconds; no session list was recorded |
| S11.14, S11.27 | the kill path allocates; the values in force would let Linux take the supervisor first |
| S12.12, S8.13 | a damaged source leads to a download, or to a stopped old server |
| S12.13, S12.24 | the weights lie on another disk and only the home's room was counted; the disk fills after the count: at the journal, a flush, a rename, a copy, on the way back |
| S13.40 | the link is down and the answer came by another way |
| S13.55 | the door hands over a connection whose key is not pinned; the stage on the other side is not the one that was asked for |
| S13.60 | no RDMA connection was made; it was agreed with somebody who is not paired; the data went over TLS and the status says RDMA |
| S16.1 | one more port; one more service; one more process that nobody's list has, while the ports and services are right |

### 16.4 The gate

- **S16.1.** The release gate of 1.0 MUST fail when a primary or a node of any system shows a second network port of Ragon, a second Ragon service, or anything of Ragon that is none of the four kinds of §2.1 (B20). The port is read from `node.json`. UDP 5353 for the announcement is named and is not counted. Test: `tests/test_ragon_service_gate.py::test_the_gate_finds_a_second_port_or_service`.

**Between 0.9.13 and N12.** On Linux the service is behind a switch, `[features] ragon_service`, off for a machine that exists; `ragon update` moves nobody until N12 has its proof. Then the switch goes and the update moves every node (A19). The Mac and the Windows node are already one service of the right shape, so N1, N2 and E6 reach them as ordinary updates. The ordinary Mac node (#5451) is complete with E9, in 0.9.13 (A7).

### 16.5 The dates

The dates are those of FrontDoor's stages. The trains are the owner's of 2026-12-29: 0.9.13 at the end of January 2027, 0.9.14 in the middle of February as the candidate for 1.0, and 1.0 at the end of February.

| FrontDoor | Release | What of this document belongs to it |
|---|---|---|
| The MVP (§2) | 0.9.12 | nothing, except the Mac advisor if it is proven (A5). The door, the authority, the certificates and the node port of 0.9.12 are FrontDoor's own work; the steps here take them over |
| Stage 2 (§4.1) | 0.9.13 | N1, E4, E5, N2, E6, E7, N3, E9, E8, E11, N4, N14: search through the primary (N3), updates ordered by the primary (N14, on the channel of N4), Mac and Windows primaries (N2, E6, E9). The code index and files behind the door are programs of the user on the primary (§1.2) and need no step here |
| Stage 3 (§4.2) | not dated there; 0.9.14 here, because ruling b wants it at 1.0 | N15, the guided command |
| No stage | 0.9.14, as B19 says | N5, E12, N6, N7, N8, N9, N10, E10, N11, N12 |
| After 1.0 (§4.3) | after 1.0 | a second primary on stand-by, and with it any copy of the primary's records on another machine |

The five points of 2026-12-30 make no step of their own. In 0.9.13 come the DNS name and the company's certificate (N2, N4) and the hand-over of proxy and certificates (N1); in 0.9.14 the audit behind a proxy (N11), and company-network mode and the proof across subnets as a whole (N12). Nothing of them is in 0.9.12.

N4 stood in 0.9.14 before the rulings. It is in 0.9.13 now, because the updates of stage 2 go over its channel. Whether these steps fit the trains has not been measured: nothing of this kind has been built before that would give a time. The leads say so when N1 and E4 are done. Open faults of the sign-in and of the gate are carried in their own issues; no step designs around them.

## 17. Open questions

None of them reopens an answer or a ruling. Each has a default that holds until the owner answers.

1. **Q1. A long prompt on a Mac where nobody is signed in.** If E1 shows that macOS ends it, what then? *Default:* the service still starts at boot and serves; status and setup say that long prompts need a signed-in person; Ragon sets no automatic login by itself; the finding comes back to the owner with the numbers. For the releases it means: the advisor is then not proven in the sense of A5 and does not go into 0.9.12; the ordinary Mac node ships in 0.9.13 with that sentence in its notes; and A3 counts as not met on the Mac, so the gate of 1.0 stays closed until the owner decides.
2. **Q2. The direct cable between two DGX Sparks is not encrypted with RDMA.** *Default:* allowed on a direct cable only, said in setup and status, with one setting that keeps TLS there. Mutual TLS (C4) still says who the other end is, but it does not protect these bytes, so this is an exception that the owner should confirm. If it is not confirmed, the cable carries TLS and C8 waits.
3. **Q3. Links in the home for moved weights (S12.16).** They keep the person's other programs working, but leave something of the service in a home until uninstall. *Default:* leave them.
4. **Q4. The hand-over of the engine link at the front port.** If E10 shows that it costs speed, may the stage have a port of its own? *Default:* no. One port is the gate for 1.0 (B20); the hand-over is repaired instead.
5. **Q5. The primary's own watchdog.** [PRIMARY_WATCHDOG](./DREAMFERENCE_PRIMARY_WATCHDOG.md) wants a second, independent program beside the services. One service per machine (B2, B20) leaves no room for it as a service. *Default:* its duties (probes, restarts, alerts) become the supervisor's; the system's service manager watches the supervisor (§2.2); nothing else runs.
6. **Q6. The old addresses.** After the move, ports 8000 and 3100 are closed to the network (B4, S8.14). Today's page promises that port 8000 goes on answering, so that people can move their tools one by one. *Default:* closed at the update that brings step E6 or E7 to the machine, 3100 with N2. The notice before the password names the new address, and `ragon-admin status` says for one version how many requests came to the old one from other machines, where the system can count them.
7. **Q7. A node and several administrators.** Every plain job on a node comes from its primary and runs as the one account named there at pairing (B9), whichever administrator sent it. *Default:* so it is, and pairing says it: "Every administrator of the cluster who sends a job here works as <account> on this machine." Jobs of other people run on the primary only (§6.1).
8. **Q8. The question on the new machine.** The pairing of 2026-12-21 has one yes, the admin's. If somebody stands in the middle, that yes protects the primary, but the new machine could be led to a false one. *Default:* the new machine asks one question too, "Does the primary show the same code?" Still nothing is typed.
9. **Q9. Programs that send no key.** From the network they are served until 1.0 today. With one checked door (B12) they are refused as soon as step N2 is in. *Default:* refused, with one sentence that names `ragon login` and the API keys. On the primary itself the paths that hold nothing of a person stay open without a sign-in before 1.0 (S5.30). Two kinds of caller can never carry Ragon's sign-in, Matrix apps and the servers of messengers; the door passes them to their one bridge, which checks them (S5.24). FRONTDOOR OP23 would leave the key optional while a primary has no nodes; B12 is the later answer and is followed until the owner says otherwise. Answer 4 of 2026-12-30 keeps "the home default (trusted LAN)"; if that is meant to bring OP23 back, it does so outside company-network mode only.
10. **Q10. The stage's own job, or a child of the supervisor.** A1 says that the stage itself is the system service; B2, the later answer, says that one supervisor starts every part. *Default:* both, one after the other. In 0.9.12, if it is proven in time, the stage has a system job of its own; from the supervisor's step N1 on it is the supervisor's child, and the update changes that without a new setup (§13.1). If the stage slips to 0.9.13 and N1 is in first, it is a child from the start.
11. **Q11. Paired peers with the air gap on.** An earlier answer (FRONTDOOR R50) let traffic inside the cluster go on; B14 says that the service then opens nothing outward. The six rulings of 23:52Z do not name this point. *Default:* B14 as it is written: no connection to a peer, so a primary answers with its own model and a split advisor rests; the announcement on the local link stays only if advertising is enabled and company-network mode is off. If the owner wants the cluster to go on, one line of `egress.json` and S9.6 and S9.8 change.
12. **Q12. A home that is made while the service runs.** It has to be closed to the service from its creation, with no person involved (§3.2, S1.2). Not shown yet: on the Mac and on Windows, that an entry on the folder in which homes are made passes to a new home and stays there; on all three, how a new home outside the usual folders is closed, which on Linux `ProtectHome` does not cover. What if a system cannot do it? *Default:* the rule stands without an exception. N1 measures it on each system and does not land on one where it fails; the finding comes back to the owner.
13. **Q13. The number of the node port.** FrontDoor says what a node's port accepts and not which number it has; 0.9.12 uses 18200. *Default:* 443, as on the primary, so that every machine has one port with one number and a machine that changes its place keeps its firewall rule.
14. **Q14. An update that the primary orders.** FrontDoor's stage 2 has the primary update its nodes, but not how a node agrees, although the service has no right to change its own program (S2.6) and A16 asks for a password. Nor does it say when the primary's own turn is, although a node of another version is held out (FRONTDOOR R42). *Default:* the person who pairs a node says yes to it once there, with that machine's password; the order names a version of the signed release and nothing else; the node's `ragon-rescue`, which is root's already (§8.3), carries it out. The nodes go first and the primary last (the one move of §8.4 begins with the primary), and only while such an order runs a node that is one release ahead is not held out. Without that yes the node is updated by a person at the node.
15. **Q15. The link between advisor stages.** *Answered by the owner, 2026-12-30:* a node accepts only its primary, with one exception, the data link between advisor stages that the primary paired and keyed. So a stage accepts its paired neighbour only, for the engine link and its status only, on the temporary port and from E10 on by ALPN at the machine's one port. Nothing of it reaches the service, a user or an account. *Still open, how the primary does it; default:* each stage makes its own key and keeps the private half (S13.22), and the primary hands each neighbour the other's public half over the node ports. Macs that are in no cluster pair by the code of §13.
16. **Q16. Where the primary's backup is kept.** FrontDoor says what is in it and not where it lies; today the forge's backup is copied to two other nodes. *Default:* never on a node, not even sealed: on a disk or a share that the administrator names. Copies that nodes have today are moved there and named to the administrator, and none remains on the node (S4.9). Not said either is what becomes of the keys, links and records that a bridge or remote access left on a primary that becomes a node, which are neither a user nor a folder. *Default:* they count with the site keys and are moved off with them; nothing of them stays.
17. **Q17. Who can read the authority's key.** FRONTDOOR R37 says only root. The service signs a node's certificate without root, from the Admin page too (FRONTDOOR R57), and A9 keeps keys readable by the service only. Ruling c settles that the authority exists and issues the certificates of the nodes; it does not say who may read the file. *Default:* A9: the file is in `keys/` of the primary, for the service account and root, and only the pairing step gets it (S4.4). If R37 is to hold word for word, each pairing needs the administrator's password at the primary.
18. **Q18. How a node accepts a primary that was moved.** FrontDoor says that each client asks once, and nothing about nodes. *Default:* the same for a node: the restored authority is known to it, and an administrator confirms the new machine once on the node. It then refuses the old one. No node changes its primary because of a certificate alone.
19. **Q19. A primary that holds an advisor stage.** Such a machine runs no model server (S11.5), and the primary is a full node (FRONTDOOR R33). *Default:* allowed, as today's advisor setup allows it: the primary then counts as one without a model of its own, its questions go to its nodes, and setup says that without a node it answers no question until the stage is removed.
20. **Q20. Clients that already know the primary when it gets a company's certificate.** FRONTDOOR R12 and R13 know only the authority's certificate, kept from first contact, and OP24 makes a client stop at another one. *Default:* FrontDoor holds word for word until an administrator sets a company's certificate. Then each client that kept the old one stops once, says that the primary has a new certificate, and asks once (OP24). From then on it trusts the company's authority for that name (§5.11). Renewal on the same primary is silent. Restore on another machine still requires the confirmation in §8.6. Open is how a client notices the other machine, because a restore can keep both the name and the company's certificate, and S5.10 lets the DNS name count there. *Default:* the client keeps the primary's node id beside the name, and asks when another node id answers under it **(guess: that a restored primary has the node id of its new machine, and that every kind of client can read it at the door; measured in step N15)**. If a kind of client cannot, the requirement stands and the finding comes back to the owner. The administrator is told this before the change.
21. **Q21. The direct cable in company-network mode.** Answer 4 of 2026-12-30 wants TLS on what listens beyond loopback; RDMA between two DGX Sparks (C8) is not encrypted (Q2). *Default:* the mode turns on the setting of Q2 that keeps TLS on the cable, and the status says that RDMA rests because of it. Outside the mode Q2 stays as it is.
22. **Q22. What cannot pass the company's proxy.** The overlay client sends UDP and the tunnel to the relay box is SSH (§7.4); neither is made for an HTTP proxy, and B8 leaves the relay box unchanged. *Default:* they follow the system's settings as far as their programs can. Where that is not enough, remote access does not start and the status says why; nothing goes round the proxy. The same holds for a proxy that wants another sign-in than a name and a password.

## 18. Against FrontDoor

FrontDoor is the design of the site; this document says how each machine runs it. There is one set of rules: where both speak of a thing, FrontDoor's number is in force and the number here is how it is done, except in the rows marked "differs, not ruled". The third column has one of four states:

- **same**: both said the same before the rulings, or a point that was added later fits FrontDoor as it is;
- **changed, a** to **f**: this document said something else, or nothing, and was changed by that ruling (§0.2);
- **open**: FrontDoor is silent, and the question has a default;
- **differs, not ruled**: an answer of 2026-12-29 or 2026-12-30, or a default of this document, departs from FrontDoor and none of the six rulings names it. The default is followed until the owner decides.

### 18.1 Machines and the door

| FrontDoor | Here | State | What the service does |
|---|---|---|---|
| R1, R2, R3, OP26: primary, node, client; one question; no nodes, no extra step | §1.3, §8.1, S1.4 | same | setup asks the one question; a client gets no service; a single machine is a primary with the same parts |
| R4: an unpaired node waits | §2.5, §5.1, S5.19 | same | it starts no model server, accepts nobody and says how to pair |
| R5, OP27: a primary becomes a node | S1.6, S4.9 | changed, b and d | the former users and their folders go into the archive, which no part can open; the site keys and backup copies are moved off the node before the conversion completes; the primary's parts do not start |
| R6: a fresh primary without a backup | §8.6, S8.25 | same | only by an administrator's command |
| R7, OP25: platforms; Mac and Windows primaries in stage 2 | N2, E6, E9 | same | the primary's parts run on all three systems from 0.9.13 on |
| R9, OP19: one name, one port for everything, on the primary | B4, §5.1, S5.1, S5.3 | changed, d | the door runs on the primary only; the system opens 443 for it without root (§3.2) |
| R9 is about the primary; the number of the node port | §5.1 | open, Q13 | 443 on a node too |
| R10, R11: found by name and certificate; only primaries are shown | B6, §5.4, S5.10 | same | a node's announcement is for its primary |
| R9, R11: the name comes from discovery; a typed name also works | answer 2 of 2026-12-30, §5.11, S5.35 | same | in a company the name is one of its DNS; multicast may be off |
| R12, R13: HTTPS, the authority's certificate, trust at first contact | C1, §5.2, §5.5 | changed, d | clients speak HTTP/2 or HTTP/1.1 to the primary's door and to nothing else |
| R12, R13, OP24: the authority's certificate at the door, a stop at another one | answer 3 of 2026-12-30, S5.36 | differs, not ruled: Q20 | FrontDoor holds until an administrator sets a company's certificate; then the door presents that one, and the authority's is for the cluster's own links |
| OP21: how other tools trust the primary | S5.36 | same | the authority's certificate stays a download; with a company's certificate a tool needs none |
| R9, OP22, OP23: exceptions to the one port and to the key | answer 4 of 2026-12-30, S5.37 | differs, not ruled: Q9, for OP23 only | in company-network mode there is no exception |
| R14, §1.3: the old model port on loopback, on the primary | A15, §5.1, S5.2, S5.33 | changed, d | the local face exists on the primary; a node has none |
| OP23: the key stays optional while there are no nodes | B12, S5.24, S5.30 | differs, not ruled: Q9 | from the network everybody is asked; on the primary itself a request without a key is served until 1.0 |
| R15: API keys; OP37: an administrator's header that names a node | §5.2, §5.3, S5.7 | same | both are checked at the door; the header is no identity and counts for an administrator only |
| R16: remote access only at the primary | B8, §7.4, S7.11, S7.13 | changed, d | the overlay client is a part of the primary; what comes from outside meets the door |
| R17, R18: only the primary checks users; a node holds no user data | B12, §5.3, S4.9 | changed, b and d | accounts are a part of the primary; no copy, no sign-in and no user's name on a node |

### 18.2 Placement, link and nodes

| FrontDoor | Here | State | What the service does |
|---|---|---|---|
| §2.4, R19 to R27, R66 to R70: placement; home first | §5.10, S5.34 | changed, f | the door places; the service adds no rule of its own |
| R28 to R31: queue, no limit for a running answer, cancel | §5.9, S5.27, S5.28 | same | a default deadline limits the wait only; a cancel stops the engine within a second |
| R32: one model, any supported build | §5.6 (`set-model`), S12.20 | same | the primary names the model; only one of the release's list is accepted |
| R33, OP38: the primary is a full node | S10.22 | changed, e | its model server is a part like a node's; a small primary loads it only when alone |
| R33 and a primary that holds an advisor stage | S11.5, S13.10 | open, Q19 | allowed, as today |
| R34: the advisor is a pool behind the primary | §13 | same | the group of stages answers as one |
| R34 and the link inside that pool | S13.22, S13.55 | answered 2026-12-30, Q15 | the one exception of R35: the data link between stages that the primary paired and keyed |
| R35: mutual TLS, the primary issues, the node accepts only the primary | B5, C2, C4, §5.5, §5.6, S5.19, S5.32 | changed, c and d | the node port refuses everybody else, for every path; the stage link of Q15 is the one exception |
| R36, OP40: the service enforces it on all of its ports | §5.1, S5.1, S5.33, S10.3 | same | engine and parts are on loopback and closed to other accounts. At pairing, close legacy user-facing listeners on that node (§5.1) |
| R36 firewall | §3.2, S8.15, row 17 | differs, not ruled on Windows | Default: installer adds the configured listener rule and removes it on uninstall. |
| R35, R40: the link and the model copy are "on the LAN" | answer 7 of 2026-12-30, §5.11, S5.38 | same | FrontDoor asks for no common subnet; in a company the LAN is its network, on the listed ports |
| R36: "SSH stays for the admin and the primary." | B5, §5.6, row 17 | differs, not ruled; no question, because B5 says it in so many words and rulings c and d leave that half of B5; answer 7 of 2026-12-30 says it again | the administrator's SSH stays. Each SSH use ends at its step in §16.2. |
| R37: the authority's key is on the primary | §4.2, S4.9 | changed, b and c | it signs every node's certificate and is on no node |
| R37: only root reads that key | §3.2, S4.4, row 18 | differs, not ruled: Q17 | the service account of the primary reads it, for the pairing step only |
| R38: the backup is the primary's; moving is a restore | §4.2, §8.6, S8.24 | changed, b | one guided command; nothing on a node |
| R38 and the place of the backup | §4.2 | open, Q16 | not on a node |
| R38, OP24: clients ask once; nodes are not named | §8.6 | open, Q18 | a node asks once too |
| R39: the pairing of 2026-12-21 | §5.5, S5.12 to S5.16 | same | the code comes from both keys; the new machine asks too (Q8) |
| R40: the primary copies the model | C6, §5.8, E12 | changed, d | the node pulls it from its primary, in pieces, never from another node |
| R42: a node with another version is held out | S8.23 | differs, not ruled: Q14, during an ordered update only | while such an order runs, a node one release ahead is not held out; at every other time R42 holds |
| R41, R43, OP41: self-test, drain, checks | §5.6, S8.9 | same | `GET status` and `GET load` answer at once, also while the model loads; the states are the primary's, and the answers name the histories that the node dropped (R67) |
| OP31: a hold for a benchmark or another GPU job | S2.4, S10.1 | same | it stops the model server of that machine; the primary's door stays open |
| R44, OP39: removal | S5.15, §5.6 (`DELETE peer`) | same | the certificate is refused at once, the secrets are wiped, the machine is unpaired |
| R45, R46, OP12, OP13: another node takes over | §5.9, S5.29 | same | a model request is safe to repeat, a tool call never |
| R47: no machine stands in for the primary | S8.25 | same | the supervisor of the primary brings it back (Q5) |

### 18.3 Work, privacy, pages and updates

| FrontDoor | Here | State | What the service does |
|---|---|---|---|
| R48, §2.8: no agent run on a node, ever | B9, B13, §6, S6.18 | changed, a | Night Shift and benchmark runs execute on the primary, other client work follows §2.8; a node refuses all of it |
| OP32: plain admin jobs stay | §6.1, S6.1 to S6.8 | changed, a | the only job that a node takes, from its primary, as the account named at pairing |
| R49, OP33: a cap on agent runs | S6.11, S11.6 | same | the ledger of the primary counts them |
| R50: traffic inside the cluster goes on with the air gap on | B14, §9.1, S9.8 | differs, not ruled: Q11 | the service opens no connection, to a peer neither |
| R50, A54: the audit covers the primary; nodes "later" | §9.2, N11 | same: N11 supplies the later date. | it covers the service on every machine, in 0.9.14 |
| R50 and the way out through a company's proxy: not mentioned | answer 5 of 2026-12-30, §9.3, S9.9, S9.10 | open, Q22 | every part uses the system's proxy and trusted certificates; the cluster's own links go direct |
| R51, OP34: histories on a node's disk are encrypted | §4.2 | same | nothing is written there before that is built; the key is not in §4.2 yet |
| R52, R53: routing log, usage | §4.3 | same | both are records of the primary; no line leaves the machine |
| R54, R55, R57: the Nodes page, caps, pairing by one click | B10, §7.5, §5.5 | changed, d | the pages are a part of the primary and exist nowhere else |
| §2.8: bridges only on the primary | B7, §7.2 | same | parts of the primary |
| OP22, §4.1: search through the primary in stage 2 | B3, §7.1, N3 | changed, d | the sidecars are parts of the primary; a node runs none |
| OP35: the primary hosts the forge | B11, §7.3, S7.7 | changed, d | the forge is a part of the primary, behind the door; no mirror on a node |
| R56, R58, R59: the upgrade, closed ports, a clear refusal | §5.1, §8.4, S5.19, S8.14, §16.2 | same | a node's legacy user-facing listeners close at pairing; a stranger at a node is told the primary's name |
| §4.1, A28: updates ordered by the primary | S8.23, N14 | same | one node at a time; each goes back by itself when it does not answer |
| §4.1: the node's consent and the primary's own turn | §5.6 (`POST update`), S8.23 | open, Q14 | a yes at pairing; the nodes first, the primary last |
| §4.1: failure drills, overhead, soak | – | same | FrontDoor's own proofs, on the build that has the steps of 0.9.13 |
| §4.2, A47: the guided command | §8.6, N15 | changed, b | before 1.0 |
| §4.3, A83: a primary on stand-by | – | changed, b | after 1.0; until then nothing is prepared for it |

Not in these tables, because the service does not touch them: R8 and R60 to R65 (proof, documents and rollout of 0.9.12), and the open points that only set a value or a word of FrontDoor (OP1 to OP11, OP14 to OP18, OP20, OP28 to OP30, OP36, OP42).


## Sources

A mark such as [D8] or [M4] leads here. **(guess)** marks what neither supports.

Makers' documents, read on 2026-12-29:

- **D1** Microsoft, JOBOBJECT_BASIC_LIMIT_INFORMATION, `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`: <https://learn.microsoft.com/en-us/windows/win32/api/winnt/ns-winnt-jobobject_basic_limit_information>
- **D2** Docker, Linux post-installation steps: <https://docs.docker.com/engine/install/linux-postinstall/>
- **D3** Docker, Engine security, "Docker daemon attack surface": <https://docs.docker.com/engine/security/>
- **D4** systemd, org.freedesktop.systemd1, the section on polkit: <https://www.freedesktop.org/software/systemd/man/latest/org.freedesktop.systemd1.html>
- **D5** NVIDIA Container Toolkit, Troubleshooting, "Containers losing access to GPUs": <https://docs.nvidia.com/datacenter/cloud-native/container-toolkit/latest/troubleshooting.html>
- **D6** Docker, dockerd, "Default cgroup parent": <https://docs.docker.com/reference/cli/dockerd/>
- **D7** Microsoft, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, `JobMemoryLimit`: <https://learn.microsoft.com/en-us/windows/win32/api/winnt/ns-winnt-jobobject_extended_limit_information>
- **D8** Apple, launchd.plist(5), read in a third party's copy of the manual pages: <https://keith.github.io/xcode-man-pages/launchd.plist.5.html>
- **D9** Linux kernel, Pressure Stall Information: <https://docs.kernel.org/accounting/psi.html>
- **D10** systemd.resource-control: <https://www.freedesktop.org/software/systemd/man/latest/systemd.resource-control.html>
- **D11** Apple, `DISPATCH_SOURCE_TYPE_MEMORYPRESSURE`: <https://developer.apple.com/documentation/dispatch/dispatch_source_type_memorypressure>
- **D12** Linux, pid_namespaces(7): <https://man7.org/linux/man-pages/man7/pid_namespaces.7.html>
- **D13** Linux, pidfd_send_signal(2): <https://man7.org/linux/man-pages/man2/pidfd_send_signal.2.html>
- **D14** Linux kernel, Control Group v2, `cgroup.kill`: <https://docs.kernel.org/admin-guide/cgroup-v2.html>
- **D15** Microsoft, Automatically Starting Services: <https://learn.microsoft.com/en-us/windows/win32/services/automatically-starting-services>
- **D16** systemd.unit, `RequiresMountsFor=`: <https://www.freedesktop.org/software/systemd/man/latest/systemd.unit.html>
- **D17** Apple, fdesetup(8), the same third party's copy: <https://keith.github.io/xcode-man-pages/fdesetup.8.html>
- **D18** Linux, ioctl_ficlone(2): <https://man7.org/linux/man-pages/man2/ioctl_ficlonerange.2.html>
- **D19** Apple, clonefile(2), the same third party's copy: <https://keith.github.io/xcode-man-pages/clonefile.2.html>
- **D20** Apple, TN3179, Understanding local network privacy: <https://developer.apple.com/documentation/technotes/tn3179-understanding-local-network-privacy>
- **D21** RFC 6189, ZRTP, section 4.4.1.1, "Hash Commitment in Diffie-Hellman Mode": <https://www.rfc-editor.org/rfc/rfc6189>
- **D22** FlatBuffers: <https://flatbuffers.dev/>
- **D23** IETF, RFC 7301, ALPN: <https://www.rfc-editor.org/rfc/rfc7301>
- **D24** NVIDIA, DGX Spark User Guide, ConnectX-7 Networking: <https://docs.nvidia.com/dgx/dgx-spark/spark-clustering.html>
- **D30** NVIDIA, DGX Spark Porting Guide, CUDA, "GPUDirect RDMA": <https://docs.nvidia.com/dgx/dgx-spark-porting-guide/latest/porting/cuda.html>
- **D25** systemd.exec(5), systemd.service(5), systemd.socket(5), read in the manual of version 255 on a DGX Spark; the current texts: <https://www.freedesktop.org/software/systemd/man/latest/systemd.exec.html> (rights and folders), <https://www.freedesktop.org/software/systemd/man/latest/systemd.service.html> (`WatchdogSec`), <https://www.freedesktop.org/software/systemd/man/latest/systemd.socket.html> (`SocketUser`, `SocketMode`)
- **D26** systemd, NEWS, on the unit name and the operation in the polkit request: <https://raw.githubusercontent.com/systemd/systemd/main/NEWS>; polkit(8), `action.lookup`: <https://www.freedesktop.org/software/polkit/docs/latest/polkit.8.html>
- **D27** Microsoft, service accounts, "Virtual accounts": <https://learn.microsoft.com/en-us/windows-server/identity/ad-ds/manage/understand-service-accounts>
- **D28** Microsoft, Task Scheduler, the S4U logon: <https://learn.microsoft.com/en-us/windows/win32/taskschd/principal-logontype>; the rights of a task: <https://learn.microsoft.com/en-us/windows/win32/taskschd/security-contexts-for-running-tasks>
- **D29** NetBird, the client in a container without rights: <https://docs.netbird.io/get-started/install/docker>; the netstack mode: <https://docs.netbird.io/how-to/netbird-on-faas>

Measurements, named by their reports in the coordinator's folder:

- **M1** The boot job on the GPU with nobody signed in (macOS 27.2, 2026-11-20): `b-mac-probe-metal-daemon.md` and DECISIONS.md, 2026-11-20 13:00 UTC.
- **M2** Power cuts with nobody signed in, a Mac and an AMD Windows node (2026-12-17): DECISIONS.md, 2026-12-17 08:55Z and 09:06Z. The Windows node had to be switched on by hand first.
- **M3** Long runs ended at the sign-in window: `mac-node-autologin.md` and `rel10-m2-owed.md`; the text is in MAC_NODE §4.2.
- **M4** A stage without root: `rel12-eng-mac3-noroot-1.md`, 2026-12-29.
- **M5** RDMA between two cabled DGX Sparks: DECISIONS.md, 2026-12-28 02:34Z and 03:19Z.
- **M6** The first counts on macOS 27.3.1: `rel12-eng-mac3-inst-1.md`, 2026-12-29 13:28Z.
