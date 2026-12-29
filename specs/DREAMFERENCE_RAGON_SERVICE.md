# The Ragon service: one service, one port, one design on Linux, Windows and Mac

**Status:** specification only, nothing of it is built. **Decided by the owner** on 2026-12-29 in three rounds, 48 answers (§0.2). **Built** in steps over 0.9.13 and 0.9.14 (§16); it gates 1.0. **Tracker:** ragon-tracker #5426, specification #5434, steps #5437, #5439, #5441, #5442, #5444, #5445, #5446, #5448, #5449, #5450, #5451, gate #5432 (§16).

## 0. How to read this

### 0.1 The design in ten lines

1. A node runs one Ragon service. It starts when the machine starts, before anybody signs in.
2. It runs under its own hidden account, which nobody can sign in with and which cannot read a user's files.
3. It is a supervisor. It starts, watches, limits and stops the parts: the model server, the door, search, speech, the bridges, the forge, remote access, the web pages.
4. One port is open to the network: 443, the door. Every part is behind it, on the machine only.
5. The door checks who is asking. The parts trust the door and nobody else.
6. Nodes talk to each other through the same door, with keys exchanged once at pairing. SSH is not needed.
7. Work on a user's files never runs in the service. It runs as that user, limited and sandboxed.
8. The parts share one memory budget, one log folder, one status and one list of allowed destinations.
9. `ragon-admin` controls it, `ragon update` updates it and goes back when it does not answer, uninstall leaves the machine as it was.
10. A client, a machine that only uses a node, installs nothing that runs in the background.

**Words.** *Service*: the one system service of a node. *Supervisor*: its main process. *Part*: a program the supervisor is responsible for. *Door*: the part that listens on the network. *Service account*: the hidden account. *Peer*: another node that is paired with this one. *Primary* and *node* are those of [FRONTDOOR §1.1](./DREAMFERENCE_FRONTDOOR.md); a single machine is a primary with no nodes, and "node" without more means either.

**Rules** are numbered `S<section>.<number>`. MUST is a rule and names one test. A test is written `path::name`; **none of the named tests exists yet**, and the other model family writes them first (A20). SHOULD is a recommendation.

**Facts** about an operating system carry a source mark, `[D25]` and so on (Sources, at the end). What nobody has read or measured is marked **(guess)** and has to be measured in the step that builds it.

### 0.2 The owner's answers and where they are

The answers are fixed. The text is the owner's record, word for word.

| Answer | Text | Section |
|---|---|---|
| A1 | Mac advisor: the STAGE itself is the system service; no relay at all. | 13 |
| A2 | Account: a dedicated hidden service account (no login), created by setup, said plainly, one admin password. | 3, 8.1 |
| A3 | Starts at boot, before anyone logs in. | 2.2, 11 |
| A4 | Weights, records, logs in a system folder owned by the service, readable by the user; weights already in a home are moved once, not downloaded again. | 4, 12 |
| A5 | Release: three-Mac advisor as a service in 0.9.12 if proven before the release is ready, else 0.9.13. The ROOT RELAY NEVER LANDS. | 13, 16 |
| A6 | Tomorrow's 08:00Z run with the root relay on our own Macs: yes, as evidence for the model chain; relay removed after. | 13 |
| A7 | The ordinary Mac node becomes a system service too, in 0.9.13, after the advisor proves the pattern. | 2.2, 16 |
| A8 | Service account rights: read weights, write own logs and records, GPU, its ports; nothing of the user's (files, keychain, repositories). | 3 |
| A9 | Keys: as now, exchanged at setup, kept in the service's folder, readable by the service only. | 4.2, 5.5 |
| A10 | Status between the Macs over the stage link itself; no remote login after setup. | 13 |
| A11 | Setup: one command on each Mac (last stage first), services pair by a short code on screen; no remote login needed. | 5.5, 13 |
| A12 | Link: fastest measured (cable, Thunderbolt, Wi-Fi), fixed at setup, re-measured at each start, status says a fall-back. | 13 |
| A13 | ONE DESIGN on Linux, Windows and Mac: one Ragon service per machine under its own service account, started at boot; spec first, built in 0.9.13. | 2, 16 |
| A14 | Linux: a systemd SYSTEM unit runs the same container under a 'ragon' service user; host-safety checks stay. | 2.4, 10, 11 |
| A15 | Clients talk to it on the same local port and API as now. | 5.1 |
| A16 | Control: any admin of the machine through ragon-admin (admin password when the service changes). | 8.2 |
| A17 | Updates: ragon update as now, restarts the service, rolls back if it does not answer; no silent updates. | 8.3 |
| A18 | Uninstall removes service, account and folders; weights on request; a check proves the machine is as before. | 8.5 |
| A19 | Existing nodes move over automatically at update, one admin password, old way restorable for one version. | 8.4 |
| A20 | Build: spec this week by engine and node leads, other-family review; tests first by the other family; Mac advisor first; strongest models; security look at the account's rights stays in the 3.0 programme unless a plain serious fault shows. | 16 |
| B1 | The line: serves the machine or the network = SERVICE (model server, gate, sidecars, forge, remote access, bridges, jobs listener); works on a user's files = the USER'S program (agent, Night Shift work, code and file indexes, desktop app). | 1 |
| B2 | ONE supervisor service per machine that starts, watches and restarts the parts as its children; one status. | 2 |
| B3 | Sidecars (web search, image search, speech-to-text): children of the service, loopback only. | 7.1 |
| B4 | ONE FRONT PORT per node to the network; everything else on loopback behind it (the gate is the door: TLS, accounts, paths). | 5.1 |
| B5 | NODE TO NODE over the front port with paired keys; SSH no longer needed. REPLACES "a second node is managed over SSH through one forced command, never an open port". | 5.5, 5.6, 14 |
| B6 | Discovery: the service announces itself, clients browse as now; found again by node id, never a stored address. | 5.4 |
| B7 | Messenger bridges: children of the service, each off until its command turns it on; Signal's separate account folded in. | 7.2 |
| B8 | Remote access: the overlay client is a child of the service; outside traffic enters by the same front port; relay box unchanged. | 7.4 |
| B9 | Node jobs: the service accepts them; each runs as the PAIRED USER, capped and sandboxed, never as the service account. | 6 |
| B10 | Web UI and admin pages: part of the service on a node, behind the front port; on a client the user's program. | 1.2, 7.5 |
| B11 | Forge: child of the service, behind the front port. | 7.3 |
| B12 | Accounts and sign-in: in the service, checked at the front port for everything; parts behind trust the door. | 5.3 |
| B13 | Night Shift: the service's clock starts it; the work runs as the user who queued it. | 6.4 |
| B14 | Air gap and egress audit: the audit covers the service and every child, one allowlist; with the air gap on the service opens nothing outward; on all three systems. | 9 |
| B15 | Logs: one folder owned by the service, one command, size-capped; nothing leaves the machine. | 4.3 |
| B16 | Host safety: the supervisor holds one memory budget for every child on every system. | 11 |
| B17 | Clients install NOTHING that runs in the background; only a node has the service. | 1.3 |
| B18 | Children: containers where they are containers today (Linux model server, sidecars), plain programs otherwise. | 2.4, 10 |
| B19 | When: spec in 0.9.13; build in steps over 0.9.13 and 0.9.14 (supervisor and front port, model server, sidecars, node-to-node without SSH, bridges, forge, remote access); done before 1.0. Nothing in 0.9.12 except the Mac advisor if proven. | 16 |
| B20 | 1.0 GATE: "one service, one port, one design on every platform" gates 1.0 (adds to the gate; may move its date). | 16 |
| C1 | Front port for clients: HTTPS with HTTP/2, the same API paths as today, streaming as server-sent events; HTTP/1.1 still accepted. | 5.2 |
| C2 | Node-to-node control: HTTP/2 with JSON bodies and a written schema. | 5.6 |
| C3 | Engine data path (advisor stages, anything split across machines): our own framed binary over TLS/TCP: a small FlatBuffers header, then raw tensor bytes, zero-copy; several streams on fast links. | 13 |
| C4 | Identity between nodes: mutual TLS with the keys exchanged at pairing; one mechanism for control and engine link. | 5.5, 13 |
| C5 | Inside a machine: loopback HTTP as today, on ports only the service account can use. | 5.7 |
| C6 | Model sync: content-addressed chunks over the front port, resumable, verified by hash; replaces rsync over SSH. | 5.8, 12 |
| C7 | Reliability rules chosen: every request has a deadline and can be cancelled; retries only for requests marked safe to repeat, with a request id. (NOT chosen in this round: one health path for every part; versioned messages across one release. The spec may still propose them; they are not owner rules.) | 5.9 |
| C8 | Fast links: BUILD THE RDMA PATH FOR DGX SPARK PAIRS NOW (not "TCP first, measure"). | 13 |

## 1. The line between the service and the user's program

### 1.1 The rule

What serves the machine or the network belongs to the service. What works on a user's files belongs to that user (B1). When one thing does both, it is cut in two at that line.

- **S1.1.** Every program Ragon installs on a node MUST be in the table of §1.2 on exactly one side. Test: `tests/test_ragon_service_line.py::test_every_installed_program_is_on_one_side`.
- **S1.2.** No process of the service account may open a file under a user's home, in a repository of a user, or in a user's keychain or credential store; it MUST be refused by the system and not only by our code. Test: `tests/test_ragon_service_line.py::test_the_service_account_is_refused_in_a_home`.

### 1.2 Who owns what

| Thing | Side | Why, and what is cut |
|---|---|---|
| Supervisor | service | §2 |
| Door (today: the model gate, the cluster's door, the paths of the web server) | service | §5 |
| Model server | service | §10 |
| Accounts and sign-in | service | B12 |
| Web search, image search, speech-to-text | service | B3 |
| Bridges: Signal, Matrix with its homeserver, Telegram, Discord and the others of `ragon chat` | service | B7. A bridge passes a message on; the answer is written by an agent run of the user |
| Forge | service | B11 |
| Overlay client, its control plane, the tunnel to the relay box | service | B8 |
| Jobs listener, Night Shift's clock | service | B9, B13. The jobs and the night's work are the user's |
| Web pages and Admin pages of a node | service | B10. The pages are the service's; the agent, the files and the threads behind them are the user's (S1.3) |
| Node monitor | service | It watches the parts; it becomes part of the supervisor |
| `ragon` in a terminal, the desktop app, the IDE extension | user | They work on the user's files |
| The agent behind a web page, a phone message or an automation | user | S1.3 |
| Night Shift's work, automations, benchmark runs | user | B13 |
| Code index, local file index | user | They read the user's files. Their memory is counted (§11) |
| Mail, Drive and Calendar service (`google_service.py`) | user | It holds the key to one person's mail. A8 keeps that out of the service account |
| `ragon sync` agent | user | It reads the user's threads. The hub's address is a path of the door |

- **S1.3.** The web part MUST NOT hold an agent, a thread or a user's file. It asks the job door of §6 for the signed-in user's own agent server, and passes its stream on. Test: `tests/test_ragon_service_line.py::test_the_web_part_starts_the_agent_as_the_user`.

### 1.3 A client

- **S1.4.** An install that is not a node MUST create no service, no scheduled task, no start-up entry and no listening port. `ragon web` and the desktop app run on a client while the user runs them. Test: `tests/test_ragon_service_line.py::test_a_client_install_leaves_nothing_in_the_background`.

Today `ragon web start` writes a per-user unit or a launchd agent, also on a client. That start is dropped on clients; `ragon web serve` in a terminal and the desktop app stay (§14, row 22).

## 2. The supervisor and its children

### 2.1 One supervisor

The supervisor is the existing crate `ragon-rs/supervisor`, which already runs the Mac node and the Windows node. Its `fleet.rs` has what a set of parts needs: restart with a growing pause, a stop after a crash loop, the check for a taken port, a memory share for each part, the order in which parts are stopped when memory is short, and one status line for each. It is extended to Linux. There is no second supervisor and no Python in this process.

- **S2.1.** A node MUST have exactly one Ragon service, and every running Ragon process that is not a user's belongs to it. Test: `ragon-rs/supervisor/tests/service_one.rs::every_part_belongs_to_the_one_service`.
- **S2.2.** The supervisor MUST start, watch, limit, restart and stop every part, and no part starts another part. Test: `ragon-rs/supervisor/tests/service_children.rs::only_the_supervisor_starts_a_part`.
- **S2.3.** When the supervisor stops or dies, every part MUST be gone within 60 seconds, 30 of them for running answers (S8.9); when the supervisor was killed, within 30. Test: `ragon-rs/supervisor/tests/service_children.rs::a_killed_supervisor_leaves_no_part`.
- **S2.4.** A part that fails MUST NOT stop another part, except one that names it as needed (§2.3). Test: `ragon-rs/supervisor/tests/service_children.rs::one_failed_part_leaves_the_others`.

### 2.2 How each system starts it

The name is `ragon-node` everywhere. It exists on the Mac and on Windows today, so a node that has it keeps it.

| | Linux | Mac | Windows |
|---|---|---|---|
| Kind | systemd system unit `ragon-node.service` | LaunchDaemon `ai.dreamference.ragon-node` | service `ragon-node` in the service manager |
| Definition | `/etc/systemd/system/`, owned by root | `/Library/LaunchDaemons/`, owned by root | the service manager's own store, changed only by an administrator |
| Account | `User=ragon` | `UserName` `_ragon`; the key only works in the system domain [D8] | `NT SERVICE\ragon-node` |
| Starts at boot | `WantedBy=multi-user.target` | `RunAtLoad` | automatic start |
| Starts again after a crash | `Restart=always` | `KeepAlive`; launchd starts a job at most once every 10 seconds by default [D8] | recovery actions, as the installer sets them today |
| Hung supervisor | `WatchdogSec`: systemd ends a service that stops sending its sign of life [D25] | none in launchd that we know of **(guess)**; a small thread of the supervisor ends the process when the main loop has not moved for 60 s | as on the Mac |
| Ends the parts with it | the unit's control group | the guard process of today (`macos_guard.rs`) | a job object that ends its processes when its last handle closes [D1] |

**Mac, local network.** Apple writes in TN3179: "macOS automatically allows local network access by: Any daemon started by `launchd`; Any program running as root; Command-line tools run from Terminal or over SSH, including any child processes they spawn", and "The exception for `launchd` daemons doesn't apply to `launchd` agents." [D20] So the service is a daemon and never an agent, and it needs no root and no question to the user. The measurement of this on our Macs, and what is still open in it, is in §13. If a release of macOS changes the rule, the node says so and stops there; Ragon never goes round the question.

**Mac, disk encryption.** With FileVault on, macOS starts no daemon until somebody has unlocked the disk ([MAC_NODE §4.2](./DREAMFERENCE_MAC_NODE.md)). "Before anyone logs in" (A3) then means after that one unlock. Setup says it in one sentence.

- **S2.5.** After a restart of the machine with nobody signed in, the service MUST run and the door answer. On a Mac with FileVault this counts from the unlock. Test: `tests/test_ragon_service_boot.py::test_the_door_answers_with_nobody_signed_in`.
- **S2.6.** The service's program and definition MUST be owned by root or the administrators, so that the service account cannot change either. Test: `tests/test_ragon_service_account.py::test_the_service_cannot_change_its_own_program`.

### 2.3 The parts

A part is a row in one file, `parts.json`, inside the release. It is not a user's setting.

| Field | Meaning |
|---|---|
| `id`, `label` | the name in the status and in the log |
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
2. The supervisor asks systemd to start and stop these units. systemd lets an account without rights do that when a polkit rule allows `org.freedesktop.systemd1.manage-units` [D4], and tells polkit the unit and the operation [D26]. The rule names the account `ragon`, the units `ragon-part-*.service`, and `start`, `stop` and `restart`.

For the owner's words this means: the unit is a systemd system unit, the same container runs under the `ragon` user (A14), and the supervisor starts, watches and restarts it (B2). It is not a child in the sense of a process tree; no container is one today either, because Docker's own service starts it.

- **S2.9.** The service account MUST NOT be able to reach the container engine's socket. Test: `tests/test_ragon_service_account.py::test_the_service_is_refused_at_the_docker_socket`.
- **S2.10.** The account MUST be able to start, stop and restart the units of the container parts and no other unit. Test: `tests/test_ragon_service_account.py::test_the_polkit_rule_covers_only_the_parts`.
- **S2.11.** What a container part runs (image, mounts, rights, command) MUST come from root-owned files. The service may choose only among the names of models and recipes that these files list (S10.12). A launch option that is not listed is written there by `ragon-admin` with the administrator's password. Test: `tests/test_ragon_service_containers.py::test_the_service_cannot_change_what_a_container_runs`.

Docker's restart policy for these containers becomes `no`: the supervisor alone decides, as `ragon-containers.service` prepares today.

### 2.5 One status

`ragon-admin status` shows it, `ragon-admin status --json` gives it to programs, and the Admin page shows the same. Every user of the machine may read it.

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
| ask for a job as a paired user (§6) | become that user, or root |
| | read a home, a repository, a keychain; use `sudo` |

- **S3.4.** The rights MUST be set by the system's own means, and a check at every start compares what is in force with this table. A right too many stops the start with one sentence. Test: `tests/test_ragon_service_account.py::test_a_right_too_many_stops_the_start`.
- **S3.5.** After setup, no process of Ragon MUST stay running as root or as the system account of Windows. Test: `tests/test_ragon_service_account.py::test_no_ragon_process_stays_as_root`.

How it is done on Linux: `NoNewPrivileges=yes`, so nothing the service starts can gain rights through a `setuid` program such as `sudo` [D25]; `ProtectHome=yes`, so `/home`, `/root` and `/run/user` are "inaccessible and empty" for it [D25]; `ProtectSystem=strict` with the folders of §4 as the only writable ones; `CapabilityBoundingSet=` empty.

On the Mac, folder rights keep the account out: a home folder's own contents are closed to other accounts for Documents, Desktop, Downloads and Library by default **(guess; the test looks at every home on the machine and names one that is open)**, and the supervisor runs its parts under Seatbelt profiles that deny `/Users`. On Windows the folder rights of a user profile name the user, SYSTEM and the administrators only **(guess, checked by the same test)**.

**Port 443 without root.** Linux: systemd opens the port and hands it over, as `ragon-door.socket` does today. Mac: launchd opens it and hands it over through the `Sockets` key, which takes a port number [D8]. Windows has no ports that only an administrator may open **(guess, to be shown by the first run)**; the installer adds the firewall rule.

**The root helper goes.** Today `ragon-node-root` runs root's steps through `sudo` for the node's user. The service cannot use `sudo`. The certificate authority's key moves into the service's `keys/` folder (A9). That is no loss: today any program of the node's account can already have the helper sign. The other verbs of the helper are steps of setup and are done by `ragon-admin` with the password.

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
| `node.json` | node id, name, role, port | read, write | read |
| `keys/` | §4.2 | read, write | no |
| `parts/<id>/` | the records of one part | that part | no |
| `accounts/` | accounts, sign-in, bindings | the accounts part | no |
| `jobs/` | §6 | write what it asked for | each user their own |
| `logs/` | §4.3 | write | read |

"Readable by the user" (A4) is read as: weights, node name and logs are readable; what holds other people's secrets or messages is not. The accounts, the forge and a bridge's messages are records of the service that belong to several people, so they are shown to each person through the door and not as files.

- **S4.1.** Every folder MUST have the owner and the rights of these tables; a start with others repairs a folder of the service and refuses one that is a link or belongs to somebody else. Test: `tests/test_ragon_service_folders.py::test_each_folder_has_its_owner_and_rights`.
- **S4.2.** A user of the machine MUST be able to read weights and logs without a password, and nothing in `keys/`, `accounts/`, `parts/` and `models/private/`. Test: `tests/test_ragon_service_folders.py::test_a_user_reads_weights_and_logs_only`.

### 4.2 Keys

| Key | Made | Used for |
|---|---|---|
| node key and certificate | at setup | the door's TLS; mutual TLS to peers |
| certificate authority (primary only) | at setup | signs the certificates of its nodes |
| peers' certificates | at pairing | who may speak as a peer |
| sign-in signing key | at setup | the accounts part |
| each part's secret (§5.7) | at every start; handed over by an inherited handle, for a container by a file in `run/`, which is in memory on Linux | loopback |
| a bridge's and the forge's own keys | by that part | in its own folder |

- **S4.3.** Keys MUST be made on the machine and be readable by the service account only. Test: `tests/test_ragon_service_folders.py::test_keys_are_made_here_and_closed`.
- **S4.8.** A key MUST NOT appear in a log, a status, a command line or an environment that another account can read. Test: `tests/test_ragon_service_folders.py::test_keys_are_never_printed`.
- **S4.4.** A part MUST get only the key it needs. Only the door and the stage of §13 read the node key; only the pairing step reads the authority. Test: `ragon-rs/supervisor/tests/service_parts.rs::a_part_gets_only_its_own_key`.

A backup holds the keys sealed with the backup's passphrase, as the authority's key is today.

### 4.3 Logs

One folder, one file for each part, the line format of [LOGGING](./DREAMFERENCE_LOGGING.md). `ragon-admin logs [PART] [--follow] [--since 1h]` reads them on all three systems. On Linux the lines of a container come to the same folder and no longer stay with Docker.

- **S4.5.** The folder MUST NOT grow over its cap: 1 GiB by default, at most 100 MiB for one part; the oldest file goes first. Test: `ragon-rs/supervisor/tests/service_logs.rs::the_folder_stays_under_its_cap`.
- **S4.6.** A full disk or a log that cannot be written MUST NOT stop a part. Test: `ragon-rs/supervisor/tests/service_logs.rs::a_full_disk_stops_no_part`.
- **S4.7.** No log line MUST leave the machine by itself. A peer gets states and numbers (§5.6), never lines. Test: `ragon-rs/supervisor/tests/service_logs.rs::no_log_line_is_sent_anywhere`.

## 5. The front port, sign-in, discovery, node to node

### 5.1 One port

**The port is 443,** the door of FRONTDOOR R9, on a primary and on a node.

| Today on the network | Then |
|---|---|
| 443, the door of a primary | the one port |
| 8000, the model port | loopback only |
| 18200, a node's port for its primary | gone; the peer paths of 443 |
| 3100, the web pages | loopback; the pages are paths of 443 |
| 8888, web search | loopback; a path of 443 |
| 3200 and 2222, the forge and its SSH | loopback; HTTPS on 443 (§7.3) |
| 6167 and 8448, the Matrix homeserver | loopback; a path of 443 |
| 7611, the link of the Mac advisor | §13: enters by 443 when the front port is there |
| 22, SSH | not Ragon's. Ragon no longer needs it and does not switch it off |

mDNS, the announcement of §5.4, is multicast on UDP 5353 and is the system's own on Linux and the Mac. On Windows the supervisor answers it, as today. The overlay client sends UDP outward (§7.4) and accepts nothing new from the local network.

**On the machine itself** programs go on using `http://127.0.0.1:8000` with the same paths (A15). That is the door too: its local face, plain HTTP on loopback. The model server's own port is a different one behind it.

- **S5.1.** A scan of a node from another machine MUST find one open TCP port of Ragon, 443. Test: `tests/test_ragon_service_door.py::test_one_port_is_open_to_the_network`.
- **S5.2.** Every path that works on `127.0.0.1:8000` today MUST work there after the move, with the same answers. Test: `tests/test_ragon_service_door.py::test_the_local_port_answers_as_before`.
- **S5.3.** If another program has port 443, setup MUST stop and name the program. The door never takes another port by itself; an administrator may name one with an option, and the announcement carries it. Test: `tests/test_ragon_service_door.py::test_a_taken_port_is_named`.

### 5.2 What the door speaks

HTTPS with HTTP/2; HTTP/1.1 is accepted (C1). TLS 1.3, and 1.2 for programs of others. Answers stream as server-sent events. The certificate comes from the primary's authority and a client keeps it from the first contact, as today ([AUTH §6](./DREAMFERENCE_AUTH.md)).

| Path | Goes to | Who |
|---|---|---|
| `/v1/*` | model server, by the placement of FRONTDOOR §2.4 | a signed-in user, an API key |
| `/oauth/*`, `/ragon/v1/*` | accounts, node facts | as today |
| `/`, `/api/*`, `/ws` | web pages | a signed-in user |
| `/admin/*` | Admin pages and their API | an admin |
| `/forge/*` | forge | a signed-in user; git with a key |
| `/search`, `/images`, `/transcribe` (new: today each has its own port) | sidecars | a signed-in user |
| `/_matrix/*` | homeserver | its own sign-in, as Matrix clients need it |
| `/hooks/*` | bridges that are called from outside | the bridge's own signature check |
| `/ragon/node/v1/*` | peers (§5.6) | a paired node's certificate |

- **S5.4.** The door MUST offer HTTP/2 and HTTP/1.1 with the same answers, and pass each piece of a stream on at once. Test: `tests/test_ragon_service_door.py::test_both_versions_stream_the_same_answer`.
- **S5.5.** A path that is not in the table MUST get 404 from the door and reach no part. Test: `tests/test_ragon_service_door.py::test_an_unknown_path_reaches_no_part`.
- **S5.6.** Before a request is known to be allowed, the door MUST limit what it costs: size of the head, number of open connections and streams for one address, and a time limit for the handshake. Test: `tests/test_ragon_service_door.py::test_a_stranger_cannot_use_up_the_door`.

### 5.3 Sign-in at the door

Accounts are a part of the service. The door asks it, for every path (B12). The rules of [AUTH](./DREAMFERENCE_AUTH.md) and [ENTERPRISE_AUTH](./DREAMFERENCE_ENTERPRISE_AUTH.md) stay: who may sign in, roles and keys. That a request without a sign-in is served and counted until 1.0 (AUTH §10) stays for the local face on 8000 only; from the network the door asks everybody.

- **S5.24.** A request from the network without a sign-in, a key or a peer's certificate MUST be refused, except for the sign-in page, the first step of pairing while it is open, and the bare answer that the door is there. Test: `tests/test_ragon_service_door.py::test_nobody_enters_from_the_network_without_a_sign_in`.
- **S5.7.** The door MUST remove every identity header that comes from outside and set its own: the user, the role, or the peer. Test: `tests/test_ragon_service_door.py::test_an_identity_header_from_outside_is_removed`.
- **S5.8.** A part MUST refuse a request that does not come from the door or the supervisor (§5.7). Test: `tests/test_ragon_service_door.py::test_a_part_refuses_everybody_but_the_door`.
- **S5.9.** When accounts do not answer, the door MUST refuse with 503 and one sentence. It never lets a request through unchecked. Test: `tests/test_ragon_service_door.py::test_no_accounts_means_no_entry`.

A primary sends nothing about a user to a node (FRONTDOOR R17). A node knows its primary and no user.

### 5.4 Discovery

The service announces `_ragon-node._tcp` with the same keys as today: through Avahi on Linux, through the system's own responder on the Mac, by itself on Windows. On Linux it asks Avahi over D-Bus, as the cluster's name does today; the file in `/etc/avahi/services` goes, because it belongs to root. Clients browse as now.

- **S5.10.** A node MUST be found by its node id, and no program may keep an address as the way to it. A remembered address may be tried first, and counts only when the certificate that answers names the node id. Test: `tests/test_ragon_service_discovery.py::test_a_node_with_a_new_address_is_found_by_id`.
- **S5.11.** The announcement MUST be made only while the door answers, and is withdrawn when the service stops. Test: `tests/test_ragon_service_discovery.py::test_a_stopped_service_is_not_announced`.

Only primaries are shown to people (FRONTDOOR R11). The off switch, `--no-advertise`, stays. The announcement carries the port, 443, and no secret.

### 5.5 Pairing without SSH

One command on each machine and a short code (A11, B5). No remote login, no password of the other machine, no file to copy.

1. On the new machine: `ragon-admin node request`, which setup also offers. The person picks the primary from the list or types its name. The machine connects to the primary's door and sends its node id, its public key and a certificate request.
2. Both machines show the same code. It is computed from both public keys and a fresh random number of each side, and each side has to fix its number before it sees the other's (S13.21). A machine in the middle would show two different codes.
3. An admin compares the two and approves on the primary: with `ragon-admin node approve`, on the Admin page, or in the messenger. Nothing is typed.
4. The new machine asks once whether the primary has shown the same code. Without this yes it does not accept a primary (question Q8).
5. The primary signs the certificate. Both keep the other's certificate and node id. From now on they use mutual TLS (C4).

This is the owner's pairing of 2026-12-21 (FRONTDOOR R39): shown on both machines, compared, approved, nothing typed. New are three things: the code comes from the keys and is no longer a random text; the new machine asks too; and the last step, where the primary logs in to the node over SSH, goes. The other way of that decision, `ragon-admin node push`, installs Ragon over SSH on a machine that has nothing yet. It stays as an installer and ends in the same pairing; afterwards Ragon does not use SSH there either.

The stages of §13 pair by the same mechanism, which is built once (step E2).

- **S5.12.** Pairing MUST work with SSH switched off on both machines. Test: `tests/test_ragon_service_pairing.py::test_two_machines_pair_without_ssh`.
- **S5.13.** A certificate MUST NOT be signed before the admin has approved the request whose code comes from exactly the two public keys that are then kept. Test: `tests/test_ragon_service_pairing.py::test_a_machine_in_the_middle_changes_the_code`.
- **S5.14.** A request MUST end after 10 minutes, and at most five may wait at a time, as today. Test: `tests/test_ragon_service_pairing.py::test_an_old_request_is_dead`.
- **S5.15.** `ragon-admin node remove` MUST take the certificate back at once: the next request of that peer is refused, also on an open connection. Test: `tests/test_ragon_service_pairing.py::test_a_removed_peer_is_refused_at_once`.
- **S5.16.** Nodes that were paired over SSH MUST be moved to this pairing by the update without a new code, over the old pairing and once; then their key line in `authorized_keys` is removed on both. Test: `tests/test_ragon_service_pairing.py::test_an_ssh_pairing_moves_over_once`.

### 5.6 What a peer may ask

HTTP/2 with JSON bodies under `/ragon/node/v1/` (C2). The schema is written down in the repository, `contracts/node-control/`, one JSON Schema for each request and answer, as `contracts/admin-api/` is today. Both sides are tested against it.

| Request | Replaces the forced command's | Safe to repeat |
|---|---|---|
| `GET info`, `GET status`, `GET load` | `info`, `status`, `monitor-status`, port 18200 | yes |
| `POST service/start`, `stop`, `set-model` | `start`, `stop`, `set-model`, `first-model` | yes, by request id |
| `POST parts/<id>/restart` | `monitor-restart` | no |
| `POST infer/*` | the model paths of port 18200 | yes (§5.9) |
| `POST jobs`, `GET jobs/<id>`, its stream, `DELETE jobs/<id>` | `job-*` | yes, by request id |
| `jobs/<name>.git/*` | the two git services | git's own |
| `GET models/*`, `GET chunks/*` | `model-receive`, `adapter-receive` | yes (§5.8) |
| `POST forge/*` | `forge-*` | by request id |
| `POST night` (to a primary only) | `night-*` | by request id |
| `POST power` | `power-*` | no |
| `DELETE peer` | `unpair` | yes |

Whoever holds a peer's key could run a program on the other machine. That was the reason for SSH in [RAGON_NODE §13.1](./DREAMFERENCE_RAGON_NODE.md): an open "run this" address "would be remote code execution for every device on the network". The reason stays right, and mutual TLS answers it: these paths do not exist for anybody without a certificate that this machine's own pairing signed.

- **S5.17.** Without the certificate of a paired peer, every path under `/ragon/node/v1/` MUST be refused before its body is read. Test: `tests/test_ragon_service_peer.py::test_a_stranger_gets_nothing_from_the_peer_paths`.
- **S5.18.** A peer MUST be able to do only what the table names; there is no general command, no shell and no path chosen by the caller. Test: `tests/test_ragon_service_peer.py::test_only_the_listed_requests_exist`.
- **S5.19.** A node MUST accept `service`, `infer` and `parts` requests from its primary only. Test: `tests/test_ragon_service_peer.py::test_a_node_obeys_only_its_primary`.
- **S5.20.** Every request and answer MUST match its schema; an unknown field is ignored, a missing one refused. Test: `tests/test_ragon_service_peer.py::test_requests_match_the_written_schema`.

*Proposal, not an owner's rule (C7):* a release SHOULD understand the requests of the release before it, so that a cluster can be updated machine by machine.

### 5.7 Inside the machine

Parts listen on loopback and speak HTTP, as today (C5). On all three systems any account of the machine can open a loopback port, so the port alone keeps nobody out. "Ports only the service account can use" is reached like this:

1. **A secret for each part.** At every start the supervisor makes a random secret for each part and hands it over through an inherited handle. The door sends it with each request. Our own parts answer 401 without it.
2. **Programs of others** that cannot check it (web search, the forge, the speech server, the engine where it lacks this) do not listen on an open port: on Linux and the Mac they listen on a socket file in `run/`, which only the account can open, or, in a container, on a port that is published nowhere and that a small forwarder of ours, which checks the secret, stands in front of. On Windows that forwarder and a firewall rule for the program do it **(guess: whether the Windows firewall filters loopback has to be measured; `confine.rs` says today that it does not)**.

- **S5.21.** A program of another account that calls a part's port directly MUST get no answer from the part. Test: `tests/test_ragon_service_loopback.py::test_another_account_gets_nothing_from_a_part`.
- **S5.22.** The local face on 8000 is the only loopback port that is meant for users. It MUST check every key and sign-in it is given as the door does; only a request without one is served, until 1.0 (§5.3). Test: `tests/test_ragon_service_loopback.py::test_the_local_face_checks_what_it_is_given`.

### 5.8 Copying a model

A machine that needs a model asks a peer for it (C6). The receiver pulls; the giver only answers.

1. `GET models/<name>` gives the list: each file with its size, its hash, and its pieces in order, each by its SHA-256.
2. The receiver writes the pieces it lacks to `models/incoming/`. Each piece is asked for by its hash, `GET chunks/<hash>`, several at a time.
3. A piece whose hash is wrong is thrown away and asked for again, at most three times.
4. When all pieces are there, each whole file is hashed again and compared with the list, and the list with the model registry of the installed release. Then the folder is moved into `models/` in one step.

A stopped copy goes on where it was, because the pieces that are there are known by their hash. A new version of a model fetches only the pieces that changed. A piece is 64 MiB **(guess, to be measured in step E12)**.

The rules for the pieces and for what arrives are S12.3 and S12.20 to S12.23.

- **S5.25.** A peer MUST give only files of models in its registry, by hash, and no path of the disk. Test: `tests/test_ragon_service_model_sync.py::test_only_registered_models_are_given`.

The folder belongs to the service (A4), and one part of it, the copying part, may write there. The model server and every other part get it read-only by their confinement (S2.8).

- **S5.23.** Only the copying part and `ragon-admin` MUST be able to change `models/`. Test: `tests/test_ragon_service_model_sync.py::test_the_model_server_cannot_change_the_weights`.

### 5.9 Deadlines, cancelling, repeating

- **S5.26.** Every request between machines and between parts MUST carry the time it has left, in milliseconds, in `Ragon-Deadline`. A part that gets less than it needs refuses at once, and nobody works after the deadline. Test: `tests/test_ragon_service_reliability.py::test_nobody_works_after_the_deadline`.
- **S5.27.** A request without the header, as other programs send it, MUST get the default of its path from the door. Test: `tests/test_ragon_service_reliability.py::test_the_door_gives_a_default_deadline`.
- **S5.28.** A closed connection, or an HTTP/2 stream that is reset, MUST stop the work behind it within one second, through every hop. Test: `tests/test_ragon_service_reliability.py::test_a_cancelled_request_stops_the_engine`.
- **S5.29.** A request MUST be repeated only when the schema marks it as safe to repeat, and then with the same `Ragon-Request-Id`. The receiver keeps ids for 10 minutes and gives the first answer again. Test: `tests/test_ragon_service_reliability.py::test_a_repeated_request_is_done_once`.

A model request that a primary sends to a node is marked safe: the node computes and changes nothing. So FRONTDOOR R45 (another node takes over when one dies) stays as it is. A tool call is never repeated.

## 6. Jobs run as the paired user

### 6.1 Who the paired user is

A job is work on somebody's files, so it is never the service's (B9). Every job has one account of the machine that it runs as, and that is settled before the first job:

| The job comes from | It runs as |
|---|---|
| a peer (`node run` on another node) | the account that was named on this machine at pairing; by default the account of the person who approved the pairing here, or who ran the request here |
| a person with a Ragon account, from a web page, a phone, an automation or Night Shift | the account of the machine that is bound to that Ragon account |
| the owner's Ragon account on a node with one user | the account that set the node up |
| a further Ragon account | its own account `ragon-acct-<id>`, as [AUTH §14.6](./DREAMFERENCE_AUTH.md) makes it today; it has no password and nobody signs in with it |

- **S6.1.** A job without a named account MUST be refused. It never falls back to the service account, to root or to another user. Test: `tests/test_ragon_service_jobs.py::test_a_job_without_an_account_is_refused`.
- **S6.2.** Only an administrator with the password MUST be able to bind a Ragon account or a peer to an account of the machine. Test: `tests/test_ragon_service_jobs.py::test_only_an_administrator_binds_an_account`.
- **S6.12.** A binding to root, SYSTEM or the service account MUST be refused. Test: `tests/test_ragon_service_jobs.py::test_a_binding_never_names_root_or_the_service`.

### 6.2 How a service without rights starts something as a user

The service account cannot become another user on any of the three systems, and it must not be able to. So the system does it. For each bound account the administrator's step installs one **job door**: a definition owned by root, with the account written in it.

| | Linux | Mac | Windows |
|---|---|---|---|
| Job door | `ragon-job-<uid>.socket` with `SocketUser=ragon`, `SocketMode=0600` [D25], and its service with `User=<account>` | a LaunchDaemon with `UserName` the account and a `Sockets` entry with `SockPathName`, `SockPathOwner` the service account and `SockPathMode` 0600 [D8] | a task of the Task Scheduler that runs as the account with the S4U logon, which stores no password [D28]; its rights let `NT SERVICE\ragon-node` run it, for which "file execute permission" on the task is enough [D28] |
| How the service uses it | it connects to the socket; the system starts the program as the account | the same | it runs the task; the program connects to a pipe of the service |
| Who else can | root | root | administrators and the account itself |

The program behind the door is `ragon job-run`, part of the release and owned by root. It takes only the number of a job, reads the job's record in `jobs/<account>/`, and checks it: the account is its own, the caps are not above those in the definition, the record is new. Then it starts the job in its sandbox.

*Not measured, each a* **(guess)** *until step N5 of §16:* that launchd starts a job of the system domain as a normal user who is not signed in, through a socket; that a job of an S4U task reaches the model server on loopback. Microsoft says such a task has "no access to either the network or encrypted files" [D28]; we read this as other machines that ask for the user's password, and not loopback. If it means loopback too, jobs on Windows stay with the account of today's `ragon-node-jobs`, and the document is changed before that is built.

- **S6.3.** The service account MUST NOT be able to start anything as a user except `ragon job-run`. Test: `tests/test_ragon_service_jobs.py::test_the_job_door_opens_for_one_program_only`.
- **S6.4.** A job MUST NOT be able to act as the service, read its folders, or use another account's job door. Test: `tests/test_ragon_service_jobs.py::test_a_job_cannot_reach_the_service`.

### 6.3 Caps and sandbox

- **S6.5.** Every job MUST have a memory cap, a time limit and a limit of processes; one without them is refused. The caps are in force from outside the job: on Linux in the unit (`MemoryMax`, `RuntimeMaxSec`, `TasksMax`), on the Mac by `ragon job-run`, which measures the job's memory each second as today, on Windows by a job object. Test: `tests/test_ragon_service_jobs.py::test_a_job_over_its_cap_ends`.
- **S6.6.** Every job MUST run in the sandbox of today: bubblewrap, Seatbelt or the Windows sandbox; the home hidden except for the job's own folder, no GPU, and no network when the air gap is on. Test: `tests/test_ragon_service_jobs.py::test_a_job_sees_only_its_folder`.
- **S6.7.** A job MUST go on when the connection of the sender ends. Test: `tests/test_ragon_service_jobs.py::test_a_job_outlives_its_sender`.
- **S6.13.** A job MUST end at its limit, at a cancel and at the service's stop. Test: `tests/test_ragon_service_jobs.py::test_a_job_ends_at_limit_cancel_and_stop`.
- **S6.8.** A peer or a user MUST see, read and cancel only their own jobs. The record carries the peer's or the user's id, set by the door. Test: `tests/test_ragon_service_jobs.py::test_a_peer_sees_only_its_own_jobs`. (Today every paired key sees every job, [RAGON_NODE §11](./DREAMFERENCE_RAGON_NODE.md); this closes it.)

An agent of a person who works at the web page is started through the same job door. It is that user's own agent server and is sandboxed as `ragon` sandboxes its commands today, not as a node job: the person works on their own files.

[FRONTDOOR R48](./DREAMFERENCE_FRONTDOOR.md) stays: no agent run is placed on a node. What a node accepts from a peer are script jobs.

### 6.4 Night Shift and automations

The clock is in the supervisor (B13). At the set time it goes through the queue of each bound account and opens that account's job door; the runner, its worktrees, its `CODEX_HOME` and its report belong to that user. There is no timer per user, and nobody has to be signed in.

- **S6.9.** A night task MUST run as the user who queued it, with nobody signed in. Test: `tests/test_ragon_service_night.py::test_a_night_task_runs_as_its_user`.
- **S6.10.** The service MUST read of a user's queue only the count, the time and the size in memory, which the user's own program hands it; it never reads a task's text. Test: `tests/test_ragon_service_night.py::test_the_clock_does_not_read_a_task`.
- **S6.11.** All runs together MUST stay in the memory budget and under the limit of FRONTDOOR R49. Test: `tests/test_ragon_service_night.py::test_runs_wait_for_memory`.

## 7. Bridges, forge, remote access, sidecars, web pages

### 7.1 Sidecars

Web search, image search with its helper, and speech-to-text are parts (B3). On Linux they are the containers of today, on the Mac and Windows the programs of today, with §2.4 and §5.7. The three LaunchDaemons of the Mac become children and their definitions go.

- **S7.1.** The sidecars MUST listen on loopback only, on a node as well, and be reached from other machines through the door. Test: `tests/test_ragon_service_sidecars.py::test_no_sidecar_is_on_the_network`.
- **S7.2.** A client's `ragon-search` MUST use the door with its sign-in. Test: `tests/test_ragon_service_sidecars.py::test_a_client_searches_through_the_door`.

### 7.2 Messenger bridges

Each bridge is a part of its own: Signal (one for each Signal account), Matrix, Telegram, Discord and the others of `ragon chat` (B7). They run on the primary only, as [BRIDGES_ON_PRIMARY](./DREAMFERENCE_RAGON_BRIDGES_ON_PRIMARY.md) says. Nothing of a bridge runs, listens or connects until its own command turns it on.

- **S7.3.** After an install and after every update, a bridge that no command turned on MUST be off, and turning one on turns on no other. Test: `tests/test_ragon_service_bridges.py::test_each_bridge_is_off_until_its_command`.
- **S7.4.** A bridge MUST read only its own folder. Test: `tests/test_ragon_service_bridges.py::test_a_bridge_cannot_read_another_bridge`.
- **S7.5.** A bridge MUST reach the agent only through the door, as the Ragon account it is bound to (AUTH §14.1). Test: `tests/test_ragon_service_bridges.py::test_a_message_becomes_the_bound_users_turn`.

**Signal's account.** Signal has the account `ragon-signal` today so that the agent, which runs as the user, cannot read its keys ([RAGON_SIGNAL §0](./DREAMFERENCE_RAGON_SIGNAL.md)). That reason holds: the service account is not the user either. The state of `/var/lib/ragon-signal*` moves to `parts/signal-<name>/`, the account and the unit go, and the link to the phone goes on working. What the separate account gave besides, being apart from Ragon's other services, S2.8 has to give.

- **S7.6.** After the move an existing Signal link MUST work without being linked again. Test: `tests/test_ragon_service_bridges.py::test_an_existing_signal_link_survives_the_move`.

### 7.3 The forge

Forgejo is a part, on loopback, behind the door at `/forge/` (B11). Its timers (tick, backup, check) become the supervisor's clock. Its limits, its backup and its rule that private repositories never leave stay.

- **S7.7.** Clone and push MUST work over HTTPS at the door with the node's sign-in or a key, without SSH. Test: `tests/test_ragon_service_forge.py::test_clone_and_push_through_the_door`.
- **S7.8.** The forge MUST accept an identity from the door only (§5.7), and its own sign-in page is not reachable. Test: `tests/test_ragon_service_forge.py::test_the_forge_trusts_only_the_door`.
- **S7.9.** Existing repositories MUST be moved once; every branch and tag is compared before the old folder is given up; and they can be moved back for one version (§8.4). Test: `tests/test_ragon_service_forge.py::test_every_ref_is_there_after_the_move`.

An existing clone has the old address in it, `http://<node>.local:3200/...` or SSH on 2222. `ragon-admin forge remotes` prints the one git line for each repository; it changes no user's repository by itself.

Mirrors on other nodes fetch through the door with their peer certificate. The GitHub mirror uses a person's `gh` sign-in today, which the service must not read (A8). It gets a key of its own that the owner gives with one command; until then it runs as the owner's job (§6).

### 7.4 Remote access

The overlay client is a part (B8), and so are the control plane and the outgoing tunnel to the relay box. The relay box is unchanged: that tunnel is SSH from the node outward, and it stays. "Without SSH" (B5) is about node to node.

NetBird's client can run without a network device and without rights: its netstack mode runs "the WireGuard stack to run entirely in userspace" and its rootless image "works without any privileges", good for incoming access, with outgoing connections only through its SOCKS proxy [D29]. The node needs exactly the incoming side. So:

- **S7.10.** The overlay client MUST run as the service account without a right over the machine's network. Test: `tests/test_ragon_service_remote.py::test_the_overlay_client_has_no_network_rights`. **(guess that its incoming connections can be led to one loopback port; if not, the client keeps a device that the installer makes, and §3.2 gets one line more.)**
- **S7.11.** From outside, only the door MUST be reachable; it checks such a request like any other. Test: `tests/test_ragon_service_remote.py::test_outside_traffic_meets_only_the_door`.
- **S7.12.** With the air gap on, the overlay client, the control plane and the tunnel MUST NOT run. Test: `tests/test_ragon_service_remote.py::test_the_air_gap_stops_remote_access`.
- **S7.13.** Remote access MUST be offered on the primary only (FRONTDOOR R16). Test: `tests/test_ragon_service_remote.py::test_a_node_offers_no_remote_access`.

### 7.5 Web pages and Admin

On a node the pages are a part behind the door (B10). They hold no agent and no files (S1.3). On a client `ragon web` and the desktop app are the user's programs and have their own loopback port, as today.

- **S7.14.** The Admin pages MUST be able to do only what the control socket of §8.2 lets an admin do, and a change that needs the machine's password is not done from the page. Test: `tests/test_ragon_service_web.py::test_admin_pages_cannot_change_the_service`.

## 8. Setup, control, update, moving, uninstall

### 8.1 Setup

One command, one password. `ragon-admin service install`, which the installers call, does this in order: look and say what will happen; ask for the password once; account, folders, definitions; keys; parts; start; wait for the door; offer pairing.

```text
This makes this computer a Ragon node.
It creates a hidden account "ragon" that runs the service. Nobody can sign in with it,
and it cannot read your files.
It opens one port to your network: 443.
You need your administrator password once.
```

- **S8.1.** Setup MUST ask for the administrator's password once at most. Test: `tests/test_ragon_service_setup.py::test_setup_asks_for_one_password`.
- **S8.18.** Setup MUST NOT keep, log or pass on the password. Test: `tests/test_ragon_service_setup.py::test_the_password_is_not_kept`.
- **S8.2.** Setup MUST write a record of each thing before it makes it, as the Mac's install record does today, on all three systems. Test: `tests/test_ragon_service_setup.py::test_everything_made_is_in_the_record`.
- **S8.3.** A setup that fails or is stopped MUST leave the machine as it was, or finish when it is run again. Test: `tests/test_ragon_service_setup.py::test_a_stopped_setup_leaves_nothing_or_goes_on`.

### 8.2 Control

`ragon-admin` talks to the supervisor through a local socket, `run/control.sock`, or a named pipe. The system tells the supervisor which account is calling.

| What | Who |
|---|---|
| status, logs, version | everybody on the machine |
| start, stop, restart, a part on or off, pairing, a peer's removal, another model of the installed release's list | an administrator of the machine; no password, because the service itself does not change |
| install, update, going back, uninstall, an account's binding, a launch option that the release does not list (S2.11) | an administrator with the password, because root's files change |

"Administrator" is a member of `sudo` or `admin` on Linux, of `admin` on the Mac, of Administrators on Windows, there from an elevated window.

- **S8.4.** The supervisor MUST take the caller's account from the system and never from the request. Test: `ragon-rs/supervisor/tests/service_control.rs::the_caller_is_who_the_system_says`.
- **S8.5.** A user who is not an administrator MUST be refused every change, with one sentence that says who can do it. Test: `ragon-rs/supervisor/tests/service_control.rs::a_plain_user_changes_nothing`.
- **S8.6.** The same `ragon-admin` commands MUST exist on all three systems. Test: `tests/test_ragon_service_control.py::test_the_commands_are_the_same_everywhere`. (On the Mac and Windows, where there is no Python, they are the launcher's.)

### 8.3 Update

`ragon update` as now (A17), with the generations and the record of [UPDATE_ROLLBACK](./DREAMFERENCE_RAGON_UPDATE_ROLLBACK.md): fetch and check the new version while the service runs; ask for the password; stop; change the record; start; ask the door and the model server; keep, or go back.

- **S8.7.** The service MUST NOT look for, fetch or install an update by itself. Test: `tests/test_ragon_service_update.py::test_the_service_never_updates_itself`.
- **S8.8.** When the door does not answer within 60 seconds after an update, or the model server not within its usual load time and half again, the version before MUST be running again without a person doing anything, and the reason is shown. Test: `tests/test_ragon_service_update.py::test_a_silent_service_is_rolled_back`.
- **S8.9.** Running answers MUST get 30 seconds to end before a stop; then clients get an error that they may repeat. Test: `tests/test_ragon_service_update.py::test_running_answers_get_time_to_end`.

### 8.4 Moving an existing node

The first update to a version with the service moves the node (A19). Nothing is asked but the password.

| Step | Linux | Mac | Windows |
|---|---|---|---|
| 1 look | list the units, containers, folders and ports of today; room on the disk; stop here if anything is unclear | the daemon and the sidecars' daemons | the three services |
| 2 build the new beside the old | account, folders, definitions; nothing started | definitions; the account exists | rights; the account exists |
| 3 stop the old | user units and containers stopped and disabled, not deleted | daemons unloaded | services stopped |
| 4 move | weights by §12.2. Records in a home the same way: the person's process hands them over as open files, the service writes its own copy, the copy is compared, the old one is put aside and not used. Folders of root are renamed by the installer | inside the same folder | inside the same folder |
| 5 start and check | the door, the model server, a question that is answered, the parts that were on | the same | the same |
| 6 keep the way back | the old definitions and a list of what moved stay for one version | the same | the same |

What moves on Linux today: `~/.config/dreamference/node-id`, node settings and pairing keys; `~/.local/share/dreamference/` with the accounts, the forge and the cluster's certificates; `/var/lib/ragon-node-root/cluster-ca`; `/var/lib/ragon-signal*`; the remote access state; the weights. What stays with the user: `~/.ragon`, the Night Shift queue, the indexes, the mail service with its secret.

A machine is a node when the service is installed. `ragon` reads `node.json` in the service's folder instead of `~/.config/dreamference/node-id`.

- **S8.10.** The move MUST keep the node id, the certificates, the accounts, the peers, the forge's repositories and every bridge's link. Test: `tests/test_ragon_service_move.py::test_a_moved_node_is_the_same_node`.
- **S8.11.** A move that fails at any step MUST end with the old way running as before. Test: `tests/test_ragon_service_move.py::test_a_failed_move_restores_the_old_way`.
- **S8.12.** For one version, `ragon update --rollback` MUST bring the old way back with everything written since the move. The records go back as they are then, not as the copy that was put aside; a format the old version cannot read refuses the step before anything changes. Test: `tests/test_ragon_service_move.py::test_the_way_back_keeps_new_records`.
- **S8.13.** No weight MUST be downloaded by a move. Test: `tests/test_ragon_service_move.py::test_a_move_downloads_nothing`.
- **S8.14.** After the move the old network ports MUST be closed, and the notice after the update names the new address and what older clients see. Test: `tests/test_ragon_service_move.py::test_the_old_ports_are_closed_and_named`.

In a cluster the primary is moved first. It speaks to a node that has not moved yet in the old way, over SSH, until that node has moved; this is the one version in which both ways exist.

### 8.5 Uninstall

`ragon-admin service uninstall`, one password. It removes what the record of S8.2 names and nothing else.

- **S8.15.** Uninstall MUST remove the service, the definitions, the job doors, the polkit rule, the firewall rules, the account, the folders and the logs. Test: `tests/test_ragon_service_uninstall.py::test_nothing_of_the_service_is_left`.
- **S8.16.** Weights MUST stay unless the user asks for their removal; accounts, the forge's repositories and the bridges' records are named with their size, and removed only after a yes. Test: `tests/test_ragon_service_uninstall.py::test_weights_and_peoples_data_need_a_yes`.
- **S8.17.** Setup MUST write a picture of the machine before its first change (accounts, groups, services, tasks, listening ports, firewall rules, the folders it will use). `ragon-admin service uninstall` compares at the end and names every difference; with none it says that the machine is as before. Test: `tests/test_ragon_service_uninstall.py::test_the_machine_is_as_before`.

## 9. Egress audit and air gap

### 9.1 One list

`egress.json` in the release is the one list of allowed destinations. Each row has a part, a name or address, a port and the reason. A part without a row reaches nothing outside the machine. The local network counts as outside, except for paired peers.

| Part | Outward | With the air gap on |
|---|---|---|
| supervisor, door, accounts, web pages, model server, speech, image search over local pictures | nothing; the door reaches paired peers; accounts reach a company's sign-in provider when one is set | the door still reaches paired peers (FRONTDOOR R50); the provider is not asked |
| web search | search engines and pages | stopped |
| image search on the web | as today | stopped |
| Signal, Telegram, Discord and the like | the service of that messenger | stopped |
| Matrix | nothing; phones come in through the door | runs on the local network |
| forge | the GitHub mirror, when set | the mirror is stopped |
| overlay client, tunnel | the relay box | stopped |

- **S9.1.** Every destination of every part MUST be in the one list, and no code has a list of its own. Test: `tests/test_ragon_service_egress.py::test_there_is_one_list`.
- **S9.2.** With the air gap on, the supervisor MUST stop every part with an outward row and refuse to start it, with a sentence that says why. Test: `tests/test_ragon_service_egress.py::test_the_air_gap_stops_every_outward_part`.
- **S9.3.** The state of the air gap MUST be read through the one reader of today, `ragon-rs/airgapped`. When it cannot be read, it counts as on. The machine's level is set by an administrator and kept in the service's folder; a user's stricter level holds for that user's work. Test: `ragon-rs/supervisor/tests/service_airgap.rs::an_unreadable_level_counts_as_on`.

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
- **S9.6.** With the air gap on, the audit MUST see no connection out of the machine except to paired peers. Test: `tests/test_ragon_service_egress.py::test_the_air_gap_leaves_only_peers`.
- **S9.7.** A release MUST pass this audit on a real machine of each of the three systems. Test: `tests/test_ragon_service_egress.py::test_the_release_gate_asks_for_three_audits`.

The system's own traffic (mDNS, updates of the system, certificate checks) is outside the verdict, and the report says so, as today.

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
- **S10.3.** It MUST listen on loopback only. The door (§5) gives the network its answers, and clients on the machine keep port 8000 with the same API (A15, B4). This ends the `0.0.0.0` of the Mac and Windows engine lines. Test: `tests/test_ragon_service_model_server.py::test_the_engine_listens_on_loopback_only`.
- **S10.4.** The engine arguments MUST be those that the registry gives for the model and the machine. The move changes who starts the engine, not how it answers. Test: `tests/test_ragon_service_model_server.py::test_the_service_launch_equals_the_registry_launch`.
- **S10.5.** The child MUST report one of `waiting` (with the reason), `starting`, `serving`, `stopping`, `stopped` and `failed` (with the reason) to the one status. `serving` needs an answer of `/v1/models` that names the expected model; an open port is not enough. Test: `ragon-rs/supervisor/src/model_child.rs::serving_needs_the_expected_model`.
- **S10.6.** After an unexpected end the supervisor MUST start it again with a growing wait. Test: `ragon-rs/supervisor/src/model_child.rs::an_unexpected_end_is_followed_by_a_growing_wait`.
- **S10.18.** After 3 memory kills in a row, each within 30 minutes of a start, the supervisor MUST leave the server `failed` and name the way out. This is today's Windows rule (`host_watch.rs`, `MAX_KILLS`, `KILL_WINDOW`), now for all three systems. Test: `ragon-rs/supervisor/src/model_child.rs::three_quick_memory_kills_end_the_restarts`.
- **S10.7.** A stop MUST let running answers finish for at most 30 seconds, then end the engine, and report `stopped` only when the process is gone and its memory is free. Test: `ragon-rs/supervisor/src/model_child.rs::stopped_means_gone_and_memory_free`.
- **S10.8.** When the supervisor dies, the engine MUST die with it, so that no engine runs unwatched. Mac: `macos_guard.rs`, as today. Windows: the Job Object with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` [D1], as today. Linux: the part unit is bound to the service's unit with `BindsTo=` and `After=`. Test: `tests/test_ragon_service_model_server.py::test_the_engine_ends_with_the_supervisor`.
- **S10.9.** Every account of the machine can open a loopback port, and the owner wants the inner ports for the service only (C5). So the engine MUST refuse a request without the key that the supervisor makes anew at each start and gives to the door and the engine through files that only the service account reads. Test: `tests/test_ragon_service_model_server.py::test_another_account_gets_nothing_from_the_engine_port`.

### 10.3 Linux: the container without giving root away

Membership in the `docker` group is root: Docker says the group "grants root-level privileges to the user" [D2], and that whoever controls the daemon can mount any host folder into a container [D3]. The service account may not have that (A8). S2.9 closes the socket to it, and S2.10 lets it start, stop and restart the part units only. Besides:

- **S10.11.** The container MUST be started by one root-owned unit, `ragon-part-model.service`, whose text is fixed at install. It runs one root-owned launcher, `/usr/local/lib/ragon/bin/ragon-part-run model`. Test: `tests/test_ragon_service_linux_container.py::test_the_part_unit_is_the_fixed_text_and_only_root_can_write_it`.
- **S10.12.** The launcher MUST take only names from the service: a model, a recipe and a set of weights, each of which has to be in the root-owned release list. It builds the whole `docker run` line itself. An unknown name, a path, an image, a mount or a free argument is refused before Docker is called. Test: `tests/test_ragon_service_linux_container.py::test_the_launcher_refuses_everything_but_listed_names`.
- **S10.14.** The container MUST run with `--user` set to the account's numbers, all capabilities dropped and `no-new-privileges`, with `<records>/models` mounted read-only and `<records>/parts/model` writable. No folder of a person is mounted. Test: `tests/test_ragon_service_linux_container.py::test_the_container_line_has_no_home_no_root_and_read_only_weights`.
- **S10.15.** The image MUST be named by digest from the release list. Test: `tests/test_ragon_service_linux_container.py::test_the_image_is_pinned_by_digest`.
- **S10.16.** NVIDIA devices MUST be given to the container by CDI. NVIDIA documents that a container whose cgroups systemd manages can lose its GPUs at a `systemctl daemon-reload`, and names CDI as a way to prevent it [D5]. Every install and update of the service reloads units, so today's `--gpus all` would break a running server. Test: `tests/test_ragon_service_linux_container.py::test_the_gpu_is_passed_by_cdi`.
- **S10.17.** The container MUST have the restart policy `no`; the supervisor alone restarts it. Test: `tests/test_ragon_service_linux_container.py::test_docker_never_restarts_the_part`.

**To measure first.** Today's image runs as root inside and keeps its caches under `/root/.cache`. That it runs as an ordinary account, with the caches in `<records>/parts/model`, is a **guess** for the NVIDIA and the AMD image. If one cannot, the repair is in the image; `ragon` in the `docker` group or a root engine is not a way out.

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
- **S11.6.** Node jobs and Night Shift work run as a person (§6) but MUST draw their cap from the same ledger. Test: `ragon-rs/supervisor/src/ledger.rs::a_job_draws_its_cap_from_the_ledger`.
- **S11.7.** The service cannot stop a person's own programs, such as the code index, which `server start` stops today. So it MUST publish `<records>/run/memory.json`, readable by everyone, with `loading`, the free budget and a time. Test: `tests/test_ragon_service_memory.py::test_the_service_publishes_its_memory_state`.
- **S11.16.** The indexers MUST pause while `memory.json` says `loading` or shows no room. Test: `tests/test_ragon_service_memory.py::test_the_indexers_pause_while_the_service_loads`.
- **S11.8.** On a machine with a separate graphics card there MUST be a second ledger for the card's memory, with the two rules named D1 and D2 in [RAGON_RTX_NODES](./DREAMFERENCE_RAGON_RTX_NODES.md) §5.2 (its numbering, not this list of sources). On an AMD machine the memory that the firmware set aside is its own line and is never counted as host memory. Test: `ragon-rs/supervisor/src/ledger.rs::card_memory_and_host_memory_are_two_budgets`.

### 11.3 What each system enforces

| | Before a load | During a load and while serving | A small child over its cap |
|---|---|---|---|
| Linux | The ledger, then the checks of `check_host_safety()`: swap, the `sysctl` values, `earlyoom` or `systemd-oomd` | Pressure from `/proc/pressure/memory`, which also offers triggers to wait on [D9], and a floor of available memory | `MemoryMax=` and `MemorySwapMax=0` on its unit [D10]; for a container `--memory` with the same `--memory-swap` |
| Mac | The ledger, then the checks of [MAC_NODE](./DREAMFERENCE_MAC_NODE.md) §4.3 | The system's memory-pressure events [D11], swap growth, a sample each second | The footprint is sampled each second; over the cap the process group is ended |
| Windows | The ledger, then the resume mark | `GlobalMemoryStatusEx` every 0.5 s: under 8 GiB for 3 s is a trip, as today | A Job Object of its own with a memory limit, nested in the service's |

- **S11.10.** Both layers MUST stay on every system: a check that refuses before a load, and a watch that ends the engine during one (the host-safety rule of AGENTS.md). Test: `tests/test_ragon_service_memory.py::test_both_layers_run_on_every_system`.
- **S11.11.** A large child MUST NOT start unless the watch already runs and has read a value. Test: `ragon-rs/supervisor/src/ledger.rs::no_watch_no_load`.
- **S11.12.** On a trip the watch MUST end one child: the one that is loading; else the one that is over its claim; else the large one. It never ends a process that it did not start. Test: `ragon-rs/supervisor/src/watch.rs::a_trip_ends_one_child_in_the_fixed_order`.
- **S11.13.** On Linux the watch MUST hold, from the start of the container, a process file descriptor of the container's first process, checked against the container's full id in the cgroup name, and send `SIGKILL` through it on a trip. The engine runs as the same account, so this needs no root and no Docker. When the first process of a PID namespace ends, the kernel kills all the others [D12], and the descriptor cannot come to mean another process [D13]. This keeps the rule of `psi_watchdog.py`: never a signal to a number from a list, never a container by its name. Stopping the part unit comes second. Test: `ragon-rs/supervisor/src/watch.rs::the_kill_goes_through_the_held_descriptor`.
- **S11.14.** The supervisor MUST be the last to be ended and allocate nothing on the kill path: `OOMScoreAdjust=-900` on Linux, memory locked at start where the system allows it. Test: `ragon-rs/supervisor/src/watch.rs::the_kill_path_allocates_nothing`.
- **S11.15.** Setup applies the host settings once, as root (today's `ragon-admin host setup`). The supervisor MUST only read them, and with an unsafe one leave the server `waiting` with the one command that repairs it. Test: `tests/test_ragon_service_memory.py::test_an_unsafe_host_leaves_the_server_waiting_with_the_command`.

That Docker's default AppArmor profile lets an ordinary process of the same account signal the container is a **guess**, measured in step E7. If it does not, S11.13 falls back to `cgroup.kill`, which kills a cgroup with everything that starts in it meanwhile [D14], opened by the root launcher and handed over as an open file.

### 11.4 The start at boot, before anybody signs in

| Order | Step | Goes on when |
|---|---|---|
| 1 | The system starts `ragon-node` (A3): `WantedBy=multi-user.target`; a LaunchDaemon with `RunAtLoad`; `SERVICE_AUTO_START`, which the service manager starts at system boot [D15] | At once; it waits for no sign-in and no network |
| 2 | The door opens and answers every model request with 503, `starting`, and `Retry-After` | At once |
| 3 | The ledger enters the claims of every part that is on | At once |
| 4 | The watch reads a first value and the host check passes | Both, else `waiting` with the reason |
| 5 | The weights are there, checked by size and by the record of their hashes (S12.4) | Else `waiting` |
| 6 | The large child loads | `serving` or `failed` |
| 7 | The small children start, one after another, within their claims | After step 6, so that the load has its room |

- **S11.20.** After a restart with nobody signed in, a client on another machine MUST get an answer of the model on each of the three systems, within 180 s of the start of the system for the default model. 180 s is the limit of G1 in MAC_NODE §8, used here for all three. Test: `tests/test_ragon_service_boot.py::test_the_run_script_refuses_a_console_user`, and the run on machines of step E9.
- **S11.21.** A step MUST NOT wait for a person, a desktop, a user's keychain or a file in a home. Test: `tests/test_ragon_service_boot.py::test_no_start_step_needs_a_home_or_a_session`.
- **S11.22.** On Linux the service MUST name its folders with `RequiresMountsFor=`, which adds the needed mounts as requirements and orders the unit after them [D16]. Test: `tests/test_ragon_service_boot.py::test_the_unit_waits_for_its_disk`.
- **S11.26.** On Linux only the part units MUST come after `docker.service`, and not the supervisor, so that a broken Docker still leaves a door and a status. Test: `tests/test_ragon_service_boot.py::test_the_supervisor_does_not_wait_for_docker`.
- **S11.23.** A step that fails MUST be tried again with a growing wait of at most 60 s. The door stays open meanwhile. Test: `ragon-rs/supervisor/src/boot.rs::a_failed_step_is_tried_again_and_the_door_stays_open`.
- **S11.24.** The small children MUST still start when the large one is `waiting` or `failed`. Test: `ragon-rs/supervisor/src/boot.rs::small_children_start_without_a_model`.

**Encrypted disks.** A Mac with FileVault starts nothing of ours before somebody unlocks it (MAC_NODE §4.2, MN3); a Linux or Windows machine that asks for a disk password is the same. "Before anyone logs in" cannot mean "before anyone unlocks the disk". For a planned restart a Mac has `fdesetup authrestart`, whose manual warns that it reduces FileVault's protection meanwhile [D17]; the service never uses it unasked.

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
- **S12.11.** The service MUST make a new file of its own from it: a copy-on-write clone where the file system has one (`FICLONE` on Linux, `clonefile` on the Mac; both only within one file system [D18, D19]), else a copy. Test: `tests/test_ragon_service_weights_move.py::test_the_moved_file_is_a_new_file_of_the_service`.
- **S12.12.** The hash MUST be taken from the new file and compared with the release's manifest. A file that fails is dropped, the source stays, and only that file is downloaded, after the update has said so. Test: `tests/test_ragon_service_weights_move.py::test_a_damaged_file_stays_and_only_it_is_fetched`.
- **S12.13.** Files MUST be moved one at a time, and a source deleted, by the person's process, only once its copy has passed and is on disk. So the move needs room for the largest file and not for a second set. With less room it stops before the first change and names the missing amount. Test: `tests/test_ragon_service_weights_move.py::test_the_move_needs_room_for_one_file_only`.
- **S12.14.** The move MUST go on after an interruption where it stopped, with no download and no lost file. Test: `tests/test_ragon_service_weights_move.py::test_a_cut_move_goes_on_without_a_download`.
- **S12.15.** Only files that the manifest names MUST be moved. Everything else in the cache is the person's and is not touched. Test: `tests/test_ragon_service_weights_move.py::test_other_models_in_the_cache_stay`.
- **S12.16.** In place of each moved file the person's process MUST leave a link to the new one, so that other programs of the person find it. Uninstall removes those links, or puts the files back if the person keeps the weights. Test: `tests/test_ragon_service_weights_move.py::test_the_old_place_leads_to_the_new_file`.
- **S12.17.** Going back to the old way, possible for one version (A19), MUST bring the files back by the same steps in the other direction, without a download. Links alone are not enough: the old version mounts the home's cache into its container, where a link to `<records>` leads nowhere. Test: `tests/test_ragon_service_weights_move.py::test_the_way_back_restores_the_files_without_a_download`.

The old server keeps running until the new files have passed. Then it stops, the service loads, and only an answer of the service ends the move. If none comes, S12.17 runs and the old server starts.

### 12.3 From node to node

Section 5 has the transport (C6). The engine's part:

- **S12.20.** A manifest MUST list each file's chunks of 64 MiB with their SHA-256, and the hash of the manifest has to be in the signed release list or come from the paired primary. Test: `tests/test_ragon_service_model_sync.py::test_a_manifest_that_nobody_vouches_for_is_refused`.
- **S12.21.** A receiver MUST ask only for the chunks it lacks, check each before it counts, keep them over a restart, and check the whole file at the end. Test: `tests/test_ragon_service_model_sync.py::test_a_cut_sync_fetches_only_the_missing_chunks`.
- **S12.22.** An advisor stage's files have holes. The holes MUST be described in the manifest, not sent, and be holes again at the receiver. Test: `tests/test_ragon_service_model_sync.py::test_holes_are_described_and_not_sent`.
- **S12.23.** A sync MUST yield: one at a time, and slower while the node answers a request. Test: `tests/test_ragon_service_model_sync.py::test_a_sync_yields_to_answers`.

64 MiB is a choice, not a measurement; step E12 may change it.

## 13. The three-Mac advisor stage, the first service

### 13.1 What it is

One model is spread over three Macs, one stage each. Each stage is a child of the service that the Mac already has: the LaunchDaemon `ai.dreamference.ragon-node` under `_ragon`. There is no new daemon, no root process and no relay (A1). (The report [M4] proposes a launchd job of its own for the stage. One supervisor per machine (B2) decides for the child; the account and the access to the network are the same.) The relay (`ai.dreamference.advisor-link`, `link_relay.py`, `mac_link_job.py`) never lands (A5). The run of 2026-12-30 with the relay is evidence for the model chain only, and the relay is removed from every Mac after it (A6).

**Release** (A5): 0.9.12 if steps E1 to E3 are proven before that release is ready, else 0.9.13. The first step keeps the stage port 7611 (`LINK_PORT`), because the front port is not there yet; with step E10 it goes.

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

**Proven:** a system job under a hidden account, and a program that it starts, reach another Mac without root, without a relay and without a click, with ssh closed, after a sign-out and after a restart. The second row carries the design of 13.1, where the stage is a child.

**Open, all in step E1:**

- Nobody signed in. After each sign-out and after the restart the Mac signed its person in again within seconds, so no count was taken at the sign-in window.
- The hidden account on macOS 27.3.1.
- The released stage program with a model, and one connection held for hours. The test program was small and made short connections.
- A direct cable (169.254.0.0/16), Thunderbolt and IPv6.
- The macOS firewall switched on.

**Where Apple's text and the measurement differ, the measurement governs.** A launchd system job whose `UserName` is the signed-in person's account is a daemon by Apple's words and was refused. The accounts 70, 401 and 402 passed and 501 did not. Where the line lies is not documented, so an update of macOS may move it. Apple also writes that macOS keeps the state for each user account; that this is the cause is a **guess**. Hence S13.1 and S13.3.

- **S13.1.** The stage MUST run under the hidden service account, with a number from 401 to 499 as the installer gives it, never under a person's account and never as root. Setup refuses to write a job with any other account. Test: `tests/test_ragon_service_mac_stage.py::test_the_stage_job_names_the_hidden_account`.
- **S13.2.** Nothing of Ragon may work around macOS's question. It MUST NOT write the settings `AllowedEthernetLocalNetworkAddresses` or `AllowedWiFiLocalNetworkAddresses`, which switch the protection off for every program [D20], nor touch the permission database, nor install a profile. If a later macOS asks for the service, setup says so, status names it, and a person answers. Test: `tests/test_ragon_service_mac_stage.py::test_nothing_writes_local_network_settings`.
- **S13.3.** Status MUST tell three cases apart: "waiting for the network" (the boot job started 8 s before the network in [M4]), "macOS refuses this Mac's service the local network" (`No route to host` for a neighbour that is announced), and "the next Mac does not answer". None of them ends the process. Test: `tests/test_ragon_service_mac_stage.py::test_the_three_reasons_for_no_neighbour_are_told_apart`.
- **S13.4.** Each start MUST try to reach the next Mac before it loads the weights. Test: `tests/test_ragon_service_mac_stage.py::test_the_neighbour_is_tried_before_the_load`.

### 13.3 The stage as a child

- **S13.10.** A Mac's service MUST have one role, `model-server` or `advisor-stage`, written by an administrator's command. The role decides which large child starts (S11.5), so setup no longer holds the model server off with `sudo`. Test: `ragon-rs/supervisor/src/stage_child.rs::the_role_decides_the_one_large_child`.
- **S13.11.** The supervisor MUST start `ragon-mac-stage` with the options, and read its exit codes, as agreed in `tests/data/mac_stage_options.json`. Exit 64 is `failed` and is not tried again; 75 is `waiting` and is. Test: `ragon-rs/supervisor/src/stage_child.rs::the_agreed_exit_codes_have_one_meaning`.
- **S13.12.** A stage MUST start at boot without a new setup. (With the relay design no stage ran after a restart until setup had run again.) Test: `ragon-rs/supervisor/src/stage_child.rs::a_boot_starts_the_recorded_stage`.
- **S13.13.** The Macs start in any order. A stage MUST wait for its neighbour without a limit and without giving up its loaded weights, and join again by itself after a lost link. An answer that was being computed fails at once. Test: `tests/test_ragon_service_mac_stage.py::test_stages_join_in_any_order_and_after_a_loss`.
- **S13.14.** The chain MUST count as healthy only when all three run the same program, model and split. A stage of another version is named and gets no question. Test: `tests/test_ragon_service_mac_stage.py::test_one_other_version_keeps_the_chain_unhealthy`.
- **S13.15.** When the chain gives no answer, a session MUST go on and say so in one sentence, as today. Test: `tests/test_ragon_service_mac_stage.py::test_a_silent_chain_never_stops_a_session`.
- **S13.16.** The supervisor MUST announce the Mac while it holds a stage, so that the others find it after a restart. Today `mac_announcement.py` does so as the person and ends with a restart. Test: `ragon-rs/supervisor/src/stage_child.rs::a_stage_is_announced_after_a_boot`.

### 13.4 Setup: one command on each Mac and a short code

`ragon-admin advisor setup --machines A B C`, on the last stage's Mac first (A11). Each run asks for the administrator password once and needs no Remote Login on any Mac.

1. On C, setup checks memory, disk, versions and signing sums, gets the weights of its stage (§12), switches the role, starts its stage and waits for its neighbour.
2. On B, setup finds C by its announcement. B and C show the same code, and the person says yes on both. Then B measures the link, starts its stage and waits for its own neighbour.
3. On A, setup does the same with B. C's command ends when B is paired, and B's when A is; the one on A ends with exit 0 only when the whole chain has answered one short question.

A stage knows only its neighbours, so two codes are enough.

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

- **S13.40.** Status between the Macs MUST go over the stage link, with the pinned keys and no remote login (A10). Test: `tests/test_ragon_service_stage_status.py::test_status_starts_no_ssh`.
- **S13.41.** A status question MUST NOT disturb an answer that is being computed. A stage that accepts a `HELLO` today drops the connection it has, which is why `stage_hello.py` sends one that has to be refused. So status gets a connection of its own with the frame kinds `STATUS_ASK` and `STATUS`, answered from a snapshot by a thread that does no computing. Test: `tests/test_ragon_service_stage_status.py::test_a_question_in_the_middle_of_an_answer_changes_no_token`.
- **S13.42.** The question passes down the chain: B answers for itself and asks C. Each step MUST end within 2 s and the whole within 5 s (C7). A step without an answer makes that stage "not reachable", never "healthy". Test: `tests/test_ragon_service_stage_status.py::test_a_silent_stage_is_not_reachable_within_the_deadline`.
- **S13.43.** The answer MUST hold only: stage number, node id, state, versions, manifest hash, split, start time, the way of the link with its speed, and free memory. No prompt, no token, no path and no account name. It is given while the stage still loads too, and a key that is not pinned gets nothing but "not ready". Test: `tests/test_ragon_service_stage_status.py::test_the_answer_has_exactly_the_agreed_fields`.

### 13.7 The engine link on every platform

This is the data path of anything that is split over machines (C3): the three Macs, the pairs of DGX Sparks and of Windows nodes.

- **S13.50.** A frame MUST be a small FlatBuffers header and then the raw tensor bytes. The header holds: protocol version, kind, session, epoch, sequence, step, request id, deadline, and for each tensor its type, shape and byte count. FlatBuffers reads such a header without unpacking it [D22]. This replaces the fixed `GLMS` structure (`stage_hello.py`, `HEADER`). Test: `tests/test_ragon_service_engine_link.py::test_both_languages_read_the_same_recorded_frames`.
- **S13.51.** Before any field is used the header MUST pass its size limit (16 KiB) and the FlatBuffers verifier, and each byte count has to equal shape times type and stay below the limit agreed at the start. Anything else ends the connection. Test: `tests/test_ragon_service_engine_link.py::test_a_wrong_header_ends_the_connection_before_any_use`.
- **S13.52.** Tensor bytes MUST be received straight into the buffer that the engine computes from, with no further copy by our code. TLS still reads every byte once to decrypt it; "zero-copy" (C3) means no parsing and no copy beside that. Test: `tests/test_ragon_service_engine_link.py::test_tensor_bytes_are_received_in_place`.
- **S13.53.** Several TLS connections MAY carry one link where a measurement at setup shows a gain. They MUST have one epoch: when one is lost, the epoch ends. Test: `tests/test_ragon_service_engine_link.py::test_one_lost_stream_ends_the_epoch`.
- **S13.54.** Stages of different protocol versions MUST refuse each other by name and compute nothing. Test: `tests/test_ragon_service_engine_link.py::test_other_versions_are_refused_by_name`.
- **S13.55.** With the front port there, the link MUST enter by port 443 only, chosen by ALPN `ragon-engine/1` (ALPN lets several protocols share one port [D23]), and nothing of a connection is used before the pinned key is checked. Ports 7611 and 18930 are then closed. Test: `tests/test_ragon_service_engine_link.py::test_the_link_enters_by_the_front_port_only`.

  How: the door looks at the first message without taking it from the connection and hands the untouched connection to the stage, which does the TLS itself. So the door is not in the path of the data. **(guess on all three systems, Windows above all; step E10 measures it. If it fails, the door passes the bytes on, and Q4 applies.)**

- **S13.56.** A question MUST have a deadline and be cancellable at every stage. No step of an answer is ever repeated by itself; a whole question may be, with the same request id (C7). Test: `tests/test_ragon_service_engine_link.py::test_a_cancel_reaches_every_stage`.

### 13.8 RDMA for a pair of DGX Sparks

Built now, not after a comparison with TCP (C8); the user is the parallel advisor (#5117). Each QSFP port of a DGX Spark appears as two Ethernet interfaces, each with its RoCE device [D24].

- **S13.60.** The two ends MUST agree on RDMA over the TLS connection of S13.55: queue numbers, memory keys and the port at each end. RDMA opens no TCP or UDP socket of ours; its frames are handled by the card. Test: `tests/test_ragon_service_rdma.py::test_rdma_opens_no_listening_socket`.
- **S13.61.** RDMA frames are not encrypted and not signed. So RDMA MUST be used only on a cable that joins the two boxes directly, with an address of that link alone, and never through a switch. When setup cannot show that, the link stays on TLS. Test: `tests/test_ragon_service_rdma.py::test_without_a_direct_cable_the_link_stays_on_tls`.
- **S13.62.** Setup and status MUST say it in one line: "Direct cable: fast, not encrypted." The sentence "The link between them is always encrypted" in advisor.md changes with it. Question Q2. Test: `tests/test_ragon_service_rdma.py::test_setup_and_status_say_that_the_cable_is_not_encrypted`.
- **S13.63.** Only the buffers of the link MUST be opened to the other box, each with a key that ends with the epoch. Test: `tests/test_ragon_service_rdma.py::test_only_the_link_buffers_are_registered`.
- **S13.64.** The stage MUST get the card without root: the unit gives the account access to the RDMA devices and the right to lock the buffers in memory, and nothing more. The locked amount is a line of the ledger. Test: `tests/test_ragon_service_rdma.py::test_the_account_gets_the_card_and_a_bounded_lock_only`.
- **S13.65.** When the cable is missing, slow or pulled, the running answer fails, and the pair MUST go on over TLS as the sequential advisor, with the reason in status (#5117). Test: `tests/test_ragon_service_rdma.py::test_a_pulled_cable_falls_back_with_the_reason`.

RDMA works between two cabled DGX Sparks, with far less throughput than the port allows; the cause was not the cable [M5]. That is open and belongs to step E11.

## 14. What each existing rule becomes

These are the rules in force today that the service changes. A text changes **with the step that builds it**, never before: until then the old rule holds. Words in quotation marks are the file's own on the base of this document (`661ef090`). The step is that of §16.

Found with `rg -n -i "forced command|over SSH|SSH pairing|:2222|:3200|enable-linger|lingering|user unit|LaunchDaemon|trusted" AGENTS.md SECURITY.md docs specs`. A place that only tells what was measured or built in the past stays.

### 14.1 AGENTS.md

| # | Old text | New text | Step |
|---|---|---|---|
| 1 | "A second node is managed over SSH through one forced command, never an open port; jobs run in a capped, sandboxed user unit." | "A second node is managed through its one front port, by a paired peer with mutual TLS; SSH is not used. A job runs as the account named at pairing, capped and sandboxed, never as the service." | N4, N5 |
| 2 | "A machine with `~/.config/dreamference/node-id` is a node and uses loopback" | "A machine with the Ragon service is a node (`node.json` in the service's folder) and uses loopback" | N12 |
| 3 | "pairing, jobs and model sync over SSH" (the table of folders, `node/`) | "pairing, jobs and model sync through the front port" | N4 |
| 4 | "Keep both layers, `check_host_safety()` before a load and the PSI watchdog during it, when touching `start_server()`" | "Keep both layers, the check before a load and the watch during it; the supervisor holds them for every part on every system" (S11.10) | E4 |
| 5 | "runs a real `ragon exec` under strace and passes only if every connection is an allowlisted loopback port and no DNS query left" | the same for a session, and: "with `--service` it covers the service and every part, against the one list in `egress.json`" | N11 |
| 6 | "the small `ragon-signal` binary is only the daemon a system account runs" | "the small `ragon-signal` binary is only the daemon that the Ragon service runs" | N7 |

### 14.2 Decisions in other specs

| # | File | Old text | New text | Step |
|---|---|---|---|---|
| 7 | ORGANISATION | "a second node is managed through one forced SSH command, never an open port" | "a second node is managed through its front port by a paired peer" | N4 |
| 8 | SINGLE_ENDPOINT | "managing and using a second node goes over SSH, never an open port" | the jobs, pairing and model sync go through the front port of the named node (§5.6). They still do not go by way of the primary's address | N4, N5, E12 |
| 9 | RAGON_NODE §4 | "What leaves loopback on the node", the table | only 443 leaves loopback (§5.1); `--no-web` closes the pages at the door | N2, N3 |
| 10 | RAGON_NODE §5.2 | "The node side: a static Avahi service file" | the service announces itself (§5.4); the file goes | N2 |
| 11 | RAGON_NODE §5.4 | "Rejected: a front-door proxy" | reversed by the owner (B4); the reasons against it are kept as failure cases: S2.3, S2.5, S8.8 | N2 |
| 12 | RAGON_NODE §13.1 | "The transport is SSH, not the open node API." | the transport is the front port with mutual TLS. The reason against an unauthenticated address stays and is S5.17 | N4 |
| 13 | RAGON_NODE §13.2 | "Pairing: `ragon-admin node add`" by a key and a password over SSH | §5.5 | N4 |
| 14 | RAGON_NODE §13.7 | "That holds only with lingering on." | a job is started by the system for the account; lingering is not needed (§6.2) | N5 |
| 15 | RAGON_NODE §15.1 | "Control between nodes uses the SSH pairing, not an open switch" | control uses the pairing of §5.5 | N4 |
| 16 | RAGON_NODE §15.3 | "Today every paired key sees every night task and job" | a peer sees its own (S6.8) | N5 |
| 17 | FRONTDOOR R36 | "The node's own service enforces this. The firewall is not changed." and "SSH stays for the admin and the primary." | the first stays on Linux and the Mac; on Windows the installer adds the rule for 443. SSH stays only as the machine's own way in for its admin; Ragon does not use it | N2, N4 |
| 18 | FRONTDOOR R37 | "The certificate authority's key is on the primary in a file that only root can read." | in the service's `keys/`, which only the service account and root can read (A9) | N1 |
| 19 | FRONTDOOR R50 | "The egress audit covers the primary only." | it covers the service on every node (B14). The first half, that traffic inside the cluster stays allowed, stays | N11 |
| 20 | FRONTDOOR OP22, OP32, OP35 | "That port is the one exception to R9 until stage 2"; "Plain admin jobs stay."; "Git goes directly to the machine that hosts the forge." | search by the door; admin jobs by the door of the named node; git by the door of the primary | N3, N5, N8 |
| 21 | FRONTDOOR R35 | "The node port accepts only the primary's certificate." (port 18200) | the same rule for the paths `infer`, `service` and `parts` on 443 (S5.19); port 18200 goes | N4 |
| 22 | RAGON_ASK §4 | "run as a systemd user unit, `ragon-web.service`" | on a node a part of the service; on a client only while the user runs it, with no start at sign-in (S1.4) | N10 |
| 23 | MAC_NODE §4.2 | "Automatic login (owner's decision, 2026-12-04)." | no sign-in is needed and setup turns none on (A3); a setting that exists stays. In force when E1 has passed; question Q1 | E1, E9 |
| 24 | MAC_NODE §4.5 | "The forced command" and "Remote Login." | not needed for Ragon; the job user goes (§6) | N4, N5 |
| 25 | MAC_NODE §4 | "Each runs as a LaunchDaemon under the role account" (the sidecars) | each is a child of the one LaunchDaemon | N3 |
| 26 | MAC_NODE §7, WINDOWS_NODE §7 | "The LAN is trusted" | not for Ragon's ports: the door checks every request (B12) | N2 |
| 27 | WINDOWS_NODE §6 | "firewall rules for TCP 8000 and 3100, the forge's ports and UDP 5353" | rules for TCP 443 and UDP 5353 | N2 |
| 28 | PRIMARY_WATCHDOG W1 | "Install a minimal standalone native executable on the primary" | question Q5; by default its duties are the supervisor's | N1 |
| 29 | NODE_HEALTH N1 | "samples each paired node over its existing authenticated SSH forced command" | over `GET status` and `GET load` (§5.6) | N4 |
| 30 | FLEET_MONITORING §3, MONITORING §7 | "the forced command's `monitor-status`" | the same record over the front port; the monitor is a part, not a user unit | N1, N4 |
| 31 | RAGON_FORGEJO | "starts the container as a user unit, `ragon-forge.service`"; "The forge listens only where the node already advertises itself"; "copied by name over SSH to two other nodes" | a part on loopback (§7.3); HTTPS at the door, SSH for git goes; the backup goes over the front port | N8 |
| 32 | RAGON_SIGNAL §0 | "The bridge runs as its own system account, `ragon-signal`, not as the user." | it runs as the service account, confined to its folder (§7.2). "Not as the user" stays | N7 |
| 33 | BRIDGES_ON_PRIMARY | "`ragon-signal.service` and `ragon-signal@<name>.service` (system units), `ragon-chat.service` (user unit" | parts; the rule "primary only" stays | N7 |
| 34 | RAGON_REMOTE_ACCESS | "kept up by the user unit `ragon-remote-tunnel.service`" | a part. The tunnel, the box and its accounts stay as they are | N9 |
| 35 | RAGON_ADAPTERS | "over the same SSH forced command as the model" | with the model over the front port, into `models/private/` | E12 |
| 36 | RAGON_NIGHT_SHIFT | "`night enable` writes it on a `# Night Shift window:` line of the timer unit"; the user's timer | the service's clock (§6.4) | N6 |
| 37 | AUTH §10, MAC_NODE §7 | "a request with no credential is served and counted until 1.0" | stays on the local face; from the network the door asks everybody (B12); question Q9 | N2 |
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
| 46 | "The link between them is always encrypted" (`docs/dev/advisor.md`) | Always, except on a direct cable between two DGX Sparks (S13.61, Q2) | E11 |
| 47 | "Stage 1 listens on port 7611, and setup allows that program on that port on private and domain networks." Two Windows nodes: a service and an account of its own (`docs/dev/advisor.md`) | The stage is a child of `ragon-node` and starts at boot (S13.12); the three go | E10 |
| 48 | "Half 0's HTTP front opens a second port, 18930" (`docs/dev/advisor.md`) | The front port (S13.55) | E10 |
| 49 | "**Cache:** `~/.cache/huggingface/hub/`, or `$HF_HOME/hub`." (DOCKER) | `models/` of the service, moved once (§12) | E5 |

The Mac relay and the status over ssh of the three-Mac advisor are on a branch that has not landed. They are not rules in force, and the relay never lands (A5).

### 14.4 Pages that follow

Each step changes the pages that describe what it changed: `docs/dev/node.md` (from "Pairing and jobs, over SSH" on; the three Windows services `ragon-node`, `ragon-node-jobs` and `ragon-node-night` become one), `docs/dev/forge.md`, `docs/dev/remote-access.md`, `docs/dev/messengers.md`, `docs/dev/egress-audit.md`, `docs/dev/host-safety.md`, `docs/dev/admin-api-remote.md`, `docs/nodes/` (connect, sidecars, one-address, mac, windows, clusters), `docs/night-shift/manage.md` ("sudo loginctl enable-linger"), `docs/reference/admin.md`, `SECURITY.md` ("The model server listens on every interface, without a key") and the rows of `specs/README.md`.

- **S14.1.** A step MUST NOT land while a rule of this section that it replaces still stands in its old form. Test: `tests/test_ragon_service_docs.py::test_no_old_rule_is_left_after_its_step`.

## 15. Threats and failure cases

| Case | Answer |
|---|---|
| **The machine and the account** | |
| A part is taken over from the network | it runs without rights of its own: §3.2; it sees its own folder only: S2.8; it cannot change what is started: S2.6, S2.11 |
| It tries to become root by the container engine | S2.9, S2.10, S10.11, S10.12 |
| It tries to become a user through a job | S6.1 to S6.4 |
| The door itself is taken over | the worst case: it holds the node key and sees what passes. It cannot read a home, start something as a user other than `ragon job-run`, or become root. What it can ask for as a bound user is a job in its sandbox: S6.5, S6.6 |
| Another account of the machine calls a part directly | S5.21, S5.22, S10.9 |
| A user of the machine tries to change the service | S8.4, S8.5 |
| **The network** | |
| Somebody on the network sends a request without signing in | the door's rules of §5.3; S5.17 |
| Somebody pretends to be the primary or a node | mutual TLS and the pinned certificate: S5.17, S13.22 |
| Somebody stands in the middle of a pairing | the codes differ: S5.13, S13.21. The code is no secret, so listening gives nothing |
| A node is stolen or taken over | S5.15 takes its certificate back; until then it can do only what §5.6 names, and a node cannot order its primary: S5.19 |
| A false announcement on the network | it only gives an address; the certificate decides (§5.4) |
| A paired node sends changed weights | S12.20, S12.21 |
| A taken-over stage sends a false header | S13.51 |
| Somebody taps the RDMA link | possible only on the direct cable: S13.61, Q2 |
| **Failures of the service** | |
| A part ends again and again | §2.1, S2.4; for the model server S10.6, S10.18 |
| The supervisor hangs or is killed | §2.2, S2.3, S10.8 |
| A load would freeze the machine; two parts count the same free memory | S11.2, S11.4, S11.10 to S11.14 |
| The watch would end a stranger's process | S11.12, S11.13 |
| A person's index fills the memory during a load | S11.7, S11.16, S11.12 |
| The disk is full | S4.5, S4.6; a move or a copy stops before its first change: S12.13 |
| Port 443 belongs to another program | setup stops before a change: S5.3 |
| An update reloads systemd and the running container loses its GPU | S10.16 |
| A new version does not answer | S8.8 |
| The power goes during a setup, a move or a copy | S8.3, S8.11, S12.13, S12.14, S12.21 |
| After a power cut nobody signs in | S2.5, S11.20, S6.9 |
| A person swaps a file for a link while an old node is moved | S12.10 to S12.12, S8.10 |
| **The cluster** | |
| The primary is off | nodes keep running and wait; clients get an error that they may repeat (FRONTDOOR) |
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

In every step the failing tests come first, from the other model family; then the code; then a review by the other family (A20). Each step has one run script, `runs/<issue>.sh` or `.ps1`, that sets up its own case, needs no person and ends with `RUN-RESULT`. "Test" names the first one that has to be red.

| Step | Work | Issue | Release | Test | Proof on a real machine |
|---|---|---|---|---|---|
| **First: the Mac advisor** | | | | | |
| E1 | What §13.2 and §10.4 leave open, above all the released stage program as a boot job with a long stream, and a long prompt with nobody signed in | #5437 | 0.9.12 or 0.9.13 | S13.3 | Two Macs, one on macOS 27.3.1 and one without automatic sign-in: at least 17 connections for each state, one of them with nobody signed in for ten minutes |
| E2 | The role, the stage as a child, pairing by a compared code, the choice of the link | #5437; the pairing code is shared with N4 | 0.9.12 if proven in time, else 0.9.13 | S13.10, S13.21 | Three Macs with Remote Login off are set up by three commands; after a restart of all three, nobody signed in, the chain answers |
| E3 | Status over the stage link; removal, with the comparison of S8.17 | #5437 | as E2 | S13.41 | Status during an answer: the same tokens. After `remove` the comparison is empty |
| **0.9.13** | | | | | |
| N1 | The account, folders, keys, logs, `parts.json`, the supervisor on Linux, one status; setup and control (§8.1, §8.2) | #5439 | 0.9.13 | S2.1 | One of each system: set up on a clean machine, restarted, nobody signed in, the status answers; a killed part comes back |
| N2 | The front port on all three systems: TLS, sign-in for everything, the pages and the model's paths, the announcement, loopback closed to other accounts | #5439 | 0.9.13 | S5.22 | One of each: a scan from another machine finds 443 and nothing else of Ragon; a client finds the node and gets an answer |
| E4 | The ledger, the watch and the order at boot | #5441 | 0.9.13 | S11.2 | One of each: a load past the budget is refused, a forced shortage ends the engine only |
| E5 | The weights folder and the move | #5441 | 0.9.13 | S12.10 | A Linux node of the last release: moved, cut in the middle, gone on, moved back; no byte of weights downloaded |
| E6 | Mac and Windows engines on loopback, under the ledger | #5441, #5451 | 0.9.13 | S10.3 | One of each: a client gets its answer through the door only |
| E7 | The Linux container under `ragon` | #5441 | 0.9.13 | S10.12 | A DGX Spark and an AMD node: it serves, the trip kills it, a `daemon-reload` does not hurt it |
| N3 | Web search, image search and speech as parts | #5442 | 0.9.13 | S7.1 | One of each: a search, a picture and a recording from a client; the old ports are closed |
| E9 | The start with nobody signed in | #5441, #5451 | 0.9.13 | S11.20 | Each of the three systems restarted at the sign-in screen; a client on another machine asks |
| E8 | The FlatBuffers frame | needs an issue | 0.9.13 | S13.51 | Three Macs and one pair: the recorded answers come out the same |
| E11 | RDMA for two DGX Sparks | #5117 | 0.9.13 | S13.61 | The cabled pair: it answers, the cable is pulled, it goes on over TLS |
| **0.9.14** | | | | | |
| N4 | Pairing by a compared code, mutual TLS, the peer requests and their schema; SSH pairings moved over | #5444 | 0.9.14 | S5.12, S5.17 | Two nodes of different systems with SSH off: paired, status, model set, removed |
| N5 | Jobs as the paired user on three systems | #5444 | 0.9.14 | S6.1 | One of each: a job from a peer runs as the named account with nobody signed in, trips its cap, survives the sender |
| E12 | Weights from node to node in chunks | #5444 | 0.9.14 | S12.21 | Two nodes, cut in the middle, over cable and Wi-Fi |
| N6 | The clock and Night Shift | #5448 | 0.9.14 | S6.9 | One of each: restarted before the hour, nobody signed in, the night's report is there |
| N7 | The bridges; Signal's account folded in | #5445 | 0.9.14 | S7.3 | A primary with a linked phone: moved, a message is answered; every other bridge is off |
| N8 | The forge behind the door | #5446 | 0.9.14 | S7.9 | A forge of the last release: moved, every ref compared, push and clone over HTTPS, moved back |
| N9 | Remote access as a part | #5446 | 0.9.14 | S7.11 | A phone outside the network reaches the door and nothing else |
| N10 | Pages and Admin on a node; no start at sign-in on a client | #5446 | 0.9.14 | S1.4, S7.14 | A client of each system: nothing of Ragon runs after a restart |
| N11 | The audit of the service, the one list, the air gap | #5450 | 0.9.14 | S9.4 | The audit with every part on, and again with the air gap on, on one of each |
| E10 | The engine link through the front port | needs an issue; after N2 | 0.9.14 | S13.55 | Three Macs: port 7611 is closed and the chain answers |
| N12 | The move of existing nodes, the way back, uninstall | #5449 | 0.9.14 | S8.11 | A node of the last release of each system with its parts on: moved, used, moved back with the new records, moved again, uninstalled, and the comparison is empty |
| **1.0** | | | | | |
| N13 | The gate: a program lists every listening port and every Ragon process of a node | #5432 | 1.0 | S16.1 | Every platform after a power cut: one service, one port |

- **S16.1.** The release gate of 1.0 MUST fail when a node of any system shows a second network port of Ragon, a second Ragon service, or a Ragon process that belongs neither to the service nor to a user's program (B20). UDP 5353 for the announcement is named and is not counted. Test: `tests/test_ragon_service_gate.py::test_the_gate_finds_a_second_port_or_service`.

**Between 0.9.13 and N12.** On Linux the service is behind a switch, `[features] ragon_service`, off for a node that exists; `ragon update` moves nobody until N12 has its proof. Then the switch goes and the update moves every node (A19). The Mac and the Windows node are already one service of the right shape, so N1, N2 and E6 reach them as ordinary updates.

**Two places where the tracker and the answers differ.** The ordinary Mac node (#5451) stands under 0.9.14, but the owner put it in 0.9.13 (A7); the table follows the owner. E8 and E10 have no issue; the gate needs E10.

**How long.** A step is cut to a few days of work with its review and its proof. Nothing of this kind has been built before that would give a measured time, so this document gives no dates, although #5434 asks for them; the leads date the rest, and 1.0 with it, when N1 and E4 are done. Open faults of the sign-in and of the gate are carried in their own issues; no step designs around them.

## 17. Open questions

None of them reopens an answer. Each has a default that holds until the owner answers.

1. **Q1. A long prompt on a Mac where nobody is signed in.** If E1 shows that macOS ends it, what then? *Default:* the service still starts at boot and serves; status and setup say that long prompts need a signed-in person; Ragon sets no automatic login by itself; the finding comes back to the owner with the numbers.
2. **Q2. The direct cable between two DGX Sparks is not encrypted with RDMA.** *Default:* allowed on a direct cable only, said in setup and status, with one setting that keeps TLS there. The choice between nodes is mutual TLS (C4), so this is an exception that the owner should confirm.
3. **Q3. Links in the home for moved weights (S12.16).** They keep the person's other programs working, but leave something of the service in a home until uninstall. *Default:* leave them.
4. **Q4. The hand-over of the engine link at the front port.** If E10 shows that it costs speed, may the stage have a port of its own? *Default:* no. One port is the gate for 1.0 (B20); the hand-over is repaired instead.
5. **Q5. The primary's own watchdog.** [PRIMARY_WATCHDOG](./DREAMFERENCE_PRIMARY_WATCHDOG.md) wants a second, independent program beside the services. One service per machine (B2, B20) leaves no room for it as a service. *Default:* its duties (probes, restarts, alerts) become the supervisor's; the system's service manager watches the supervisor (§2.2); nothing else runs.
6. **Q6. The old addresses.** After the move, ports 8000 and 3100 are closed to the network (B4, S8.14). Today's page promises that port 8000 goes on answering, so that people can move their tools one by one. *Default:* closed at the update. The notice before the password names the new address, and `ragon-admin status` says for one version how many requests came to the old one from other machines, where the system can count them.
7. **Q7. A peer with several people.** All jobs from one paired machine run here as the one account named at pairing (B9), whoever sent them there. *Default:* so it is, and pairing says it: "Everybody who may send jobs from this machine will work as <account> here." A person who needs an account of their own uses a Ragon account (§6.1).
8. **Q8. The question on the new machine.** The pairing of 2026-12-21 has one yes, the admin's. If somebody stands in the middle, that yes protects the primary, but the new machine could be led to a false one. *Default:* the new machine asks one question too, "Does the primary show the same code?" Still nothing is typed.
9. **Q9. Programs that send no key.** From the network they are served until 1.0 today. With one checked door (B12) they are refused as soon as step N2 is in. *Default:* refused, with one sentence that names `ragon login` and the API keys. On the node itself nothing changes before 1.0.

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
- **D25** systemd.exec(5), systemd.service(5), systemd.socket(5), read in the manual of version 255 on a DGX Spark; the current text: <https://www.freedesktop.org/software/systemd/man/latest/systemd.exec.html>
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
