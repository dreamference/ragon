# The Ragon service: one service, one port, one design on Linux, Windows and Mac

**Status:** specification only, nothing of it is built. **Decided by the owner** on 2026-12-29 in three rounds, 48 answers (§0.2). **Built** in steps over 0.9.13 and 0.9.14 (§16); it gates 1.0. **Tracker:** ragon-tracker #5426, steps #5428, #5429, #5430, #5431, #5433, #5436, #5438, gate #5440.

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

**Facts** about an operating system carry a source mark, `[L1]` and so on (Sources, at the end). What nobody has read or measured is marked **(guess)** and has to be measured in the step that builds it.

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

- **S2.1.** A node MUST have exactly one Ragon service, and every running Ragon process that is not a user's MUST belong to it. Test: `ragon-rs/supervisor/tests/service_one.rs::every_part_belongs_to_the_one_service`.
- **S2.2.** The supervisor MUST start, watch, limit, restart and stop every part, and no part starts another part. Test: `ragon-rs/supervisor/tests/service_children.rs::only_the_supervisor_starts_a_part`.
- **S2.3.** When the supervisor stops or dies, every part MUST be gone within 30 seconds, also when the supervisor was killed. Test: `ragon-rs/supervisor/tests/service_children.rs::a_killed_supervisor_leaves_no_part`.
- **S2.4.** A part that fails MUST NOT stop another part, except one that names it as needed (§2.3). Test: `ragon-rs/supervisor/tests/service_children.rs::one_failed_part_leaves_the_others`.

### 2.2 How each system starts it

The name is `ragon-node` everywhere. It exists on the Mac and on Windows today, so a node that has it keeps it.

| | Linux | Mac | Windows |
|---|---|---|---|
| Kind | systemd system unit `ragon-node.service` | LaunchDaemon `ai.dreamference.ragon-node` | service `ragon-node` in the service manager |
| Definition | `/etc/systemd/system/`, owned by root | `/Library/LaunchDaemons/`, owned by root | the service manager's own store, changed only by an administrator |
| Account | `User=ragon` | `UserName` `_ragon`; the key only works in the system domain [M2] | `NT SERVICE\ragon-node` |
| Starts at boot | `WantedBy=multi-user.target` | `RunAtLoad` | automatic start |
| Starts again after a crash | `Restart=always` | `KeepAlive`; launchd starts a job at most once every 10 seconds by default [M2] | recovery actions, as the installer sets them today |
| Hung supervisor | `WatchdogSec`: systemd ends a service that stops sending its sign of life [L1] | none in launchd that we know of **(guess)**; a small thread of the supervisor ends the process when the main loop has not moved for 60 s | as on the Mac |
| Ends the parts with it | the unit's control group | the guard process of today (`macos_guard.rs`) | a job object that ends its processes when its last handle closes [W3] |

**Mac, local network.** Apple writes in TN3179: "macOS automatically allows local network access by: Any daemon started by `launchd`; Any program running as root; Command-line tools run from Terminal or over SSH, including any child processes they spawn", and "The exception for `launchd` daemons doesn't apply to `launchd` agents." [M1] So the service is a daemon and never an agent, and it needs no root and no question to the user. The measurement of this on our Macs, and what is still open in it, is in §13. If a release of macOS changes the rule, the node says so and stops there; Ragon never goes round the question.

**Mac, disk encryption.** With FileVault on, macOS starts no daemon until somebody has unlocked the disk ([MAC_NODE §4.2](./DREAMFERENCE_MAC_NODE.md)). "Before anyone logs in" (A3) then means after that one unlock. Setup says it in one sentence.

- **S2.5.** After a restart of the machine with nobody signed in, the service MUST run and the door MUST answer. On a Mac with FileVault this counts from the unlock. Test: `tests/test_ragon_service_boot.py::test_the_door_answers_with_nobody_signed_in`.
- **S2.6.** The service's program and definition MUST be owned by root or the administrators, and the service account MUST NOT be able to change either. Test: `tests/test_ragon_service_account.py::test_the_service_cannot_change_its_own_program`.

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

- **S2.7.** A part that is not in `parts.json` MUST NOT be started, and the file MUST be the installed release's. Test: `ragon-rs/supervisor/tests/service_parts.rs::an_unknown_part_is_refused`.
- **S2.8.** A part MUST be confined to its own folder: it reads and writes `parts/<id>/` and reads only what its row names. Two parts run under the same account, so the account alone does not separate them. Test: `ragon-rs/supervisor/tests/service_parts.rs::a_part_cannot_read_another_parts_folder`.

How a part is confined: on Linux bubblewrap with the AppArmor profile that `ragon-admin host setup` installs today; on the Mac a Seatbelt profile, as for jobs today (`seatbelt.rs`); on Windows a restricted token and folder rights for each part **(guess: `NT SERVICE` accounts for each part, as today for `ragon-node-jobs`, may be simpler, but each is a second service and B2 wants one)**.

The supervisor asks every part the same way whether it is ready: `GET /healthz` on its own port, answered within 2 seconds. Where a program of others has no such path, its row names the path it has. *This is a proposal (SHOULD), not one of the owner's rules (C7).*

### 2.4 Containers

Containers stay where they are containers today (B18): on Linux the model server and the sidecars. On the Mac and on Windows every part is a program.

**The service account is not in the `docker` group.** Docker's own page says the group "grants root-level privileges to the user" [L3], so a service in it would have every right on the machine, and §3 would be empty words.

So a container part is started in two steps:

1. The installer writes one root-owned system unit for each container part, `ragon-part-<id>.service`, inside the slice `ragon-node.slice`. Its text is fixed: the image by its digest, the mounts, the memory limit, no more rights than today, and the container's process runs as the account `ragon`.
2. The supervisor asks systemd to start and stop these units. systemd lets an account without rights do that when a polkit rule allows `org.freedesktop.systemd1.manage-units` [L2], and tells polkit the unit and the operation [L4]. The rule names the account `ragon`, the units `ragon-part-*.service`, and `start`, `stop` and `restart`.

For the owner's words this means: the unit is a systemd system unit, the same container runs under the `ragon` user (A14), and the supervisor starts, watches and restarts it (B2). It is not a child in the sense of a process tree; no container is one today either, because Docker's own service starts it.

- **S2.9.** The service account MUST NOT be able to reach the container engine's socket. Test: `tests/test_ragon_service_account.py::test_the_service_is_refused_at_the_docker_socket`.
- **S2.10.** The account MUST be able to start, stop and restart the units of the container parts and no other unit. Test: `tests/test_ragon_service_account.py::test_the_polkit_rule_covers_only_the_parts`.
- **S2.11.** What a container part runs (image, mounts, rights, command) MUST come from root-owned files. A changed model or launch option is written there by `ragon-admin` with the administrator's password. Test: `tests/test_ragon_service_containers.py::test_the_service_cannot_change_what_a_container_runs`.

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
| Kind | system account, no password, shell `nologin` | role account, no password, hidden from the sign-in window | virtual account; Windows manages it and it has no password to set [W1] |
| Made by | the installer, with `systemd-sysusers` | the installer, as today | the service manager |
| Groups | `render` and `video` for the GPU, nothing else | its own | the one that lets it read performance counters, as today |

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

How it is done on Linux: `NoNewPrivileges=yes`, so nothing the service starts can gain rights through a `setuid` program such as `sudo` [L1]; `ProtectHome=yes`, so `/home`, `/root` and `/run/user` are "inaccessible and empty" for it [L1]; `ProtectSystem=strict` with the folders of §4 as the only writable ones; `CapabilityBoundingSet=` empty.

On the Mac, folder rights keep the account out: a home folder's own contents are closed to other accounts for Documents, Desktop, Downloads and Library by default **(guess; the test looks at every home on the machine and names one that is open)**, and the supervisor runs its parts under Seatbelt profiles that deny `/Users`. On Windows the folder rights of a user profile name the user, SYSTEM and the administrators only **(guess, checked by the same test)**.

**Port 443 without root.** Linux: systemd opens the port and hands it over, as `ragon-door.socket` does today. Mac: launchd opens it and hands it over through the `Sockets` key, which takes a port number [M2]. Windows has no ports that only an administrator may open **(guess, to be shown by the first run)**; the installer adds the firewall rule.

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
| `models/incoming/` | a model that is being received | read, write | no |
| `node.json` | node id, name, role, port | read, write | read |
| `keys/` | §4.2 | read, write | no |
| `parts/<id>/` | the records of one part | that part | no |
| `accounts/` | accounts, sign-in, bindings | the accounts part | no |
| `jobs/` | §6 | write what it asked for | each user their own |
| `logs/` | §4.3 | write | read |

"Readable by the user" (A4) is read as: weights, node name and logs are readable; what holds other people's secrets or messages is not. The accounts, the forge and a bridge's messages are records of the service that belong to several people, so they are shown to each person through the door and not as files.

- **S4.1.** Every folder MUST have the owner and the rights of these tables; a start with others repairs a folder of the service and refuses one that is a link or belongs to somebody else. Test: `tests/test_ragon_service_folders.py::test_each_folder_has_its_owner_and_rights`.
- **S4.2.** A user of the machine MUST be able to read weights and logs without a password, and MUST be refused at `keys/`, `accounts/` and `parts/`. Test: `tests/test_ragon_service_folders.py::test_a_user_reads_weights_and_logs_only`.

### 4.2 Keys

| Key | Made | Used for |
|---|---|---|
| node key and certificate | at setup | the door's TLS; mutual TLS to peers |
| certificate authority (primary only) | at setup | signs the certificates of its nodes |
| peers' certificates | at pairing | who may speak as a peer |
| sign-in signing key | at setup | the accounts part |
| each part's secret (§5.7) | at every start, never on disk | loopback |
| a bridge's and the forge's own keys | by that part | in its own folder |

- **S4.3.** Keys MUST be readable by the service account only, MUST be made on the machine, and MUST NOT appear in a log, a status, a command line or an environment that another account can read. Test: `tests/test_ragon_service_folders.py::test_keys_are_closed_and_never_printed`.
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
- **S5.3.** If another program has port 443, setup MUST stop and name the program. The door never takes another port by itself. Test: `tests/test_ragon_service_door.py::test_a_taken_port_is_named`.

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

- **S5.4.** The door MUST offer HTTP/2 and HTTP/1.1 with the same answers, and MUST pass each piece of a stream on at once. Test: `tests/test_ragon_service_door.py::test_both_versions_stream_the_same_answer`.
- **S5.5.** A path that is not in the table MUST get 404 from the door and MUST NOT reach a part. Test: `tests/test_ragon_service_door.py::test_an_unknown_path_reaches_no_part`.
- **S5.6.** Before a request is known to be allowed, the door MUST limit what it costs: size of the head, number of open connections and streams for one address, and a time limit for the handshake. Test: `tests/test_ragon_service_door.py::test_a_stranger_cannot_use_up_the_door`.

### 5.3 Sign-in at the door

Accounts are a part of the service. The door asks it, for every path (B12). The rules of [AUTH](./DREAMFERENCE_AUTH.md) and [ENTERPRISE_AUTH](./DREAMFERENCE_ENTERPRISE_AUTH.md) stay: who may sign in, roles, keys, and that a request without a sign-in is served and counted until 1.0 where AUTH §10 says so.

- **S5.7.** The door MUST remove every identity header that comes from outside and set its own: the user, the role, or the peer. Test: `tests/test_ragon_service_door.py::test_an_identity_header_from_outside_is_removed`.
- **S5.8.** A part MUST refuse a request that does not come from the door or the supervisor (§5.7). Test: `tests/test_ragon_service_door.py::test_a_part_refuses_everybody_but_the_door`.
- **S5.9.** When accounts do not answer, the door MUST refuse with 503 and one sentence. It never lets a request through unchecked. Test: `tests/test_ragon_service_door.py::test_no_accounts_means_no_entry`.

A primary sends nothing about a user to a node (FRONTDOOR R17). A node knows its primary and no user.

### 5.4 Discovery

The service announces `_ragon-node._tcp` with the same keys as today: through Avahi on Linux, through the system's own responder on the Mac, by itself on Windows. On Linux it asks Avahi over D-Bus, as the cluster's name does today; the file in `/etc/avahi/services` goes, because it belongs to root. Clients browse as now.

- **S5.10.** A node MUST be found by its node id, and no program may keep an address as the way to it. A remembered address may be tried first, and counts only when the certificate that answers names the node id. Test: `tests/test_ragon_service_discovery.py::test_a_node_with_a_new_address_is_found_by_id`.
- **S5.11.** The announcement MUST be made only while the door answers, and MUST be withdrawn when the service stops. Test: `tests/test_ragon_service_discovery.py::test_a_stopped_service_is_not_announced`.

Only primaries are shown to people (FRONTDOOR R11). The off switch, `--no-advertise`, stays. The announcement carries the port, 443, and no secret.

### 5.5 Pairing without SSH

One command on each machine and a short code (A11, B5). No remote login, no password of the other machine, no file to copy.

1. On the primary, an admin opens pairing: `ragon-admin node add`, or the button in Admin. It stays open for 10 minutes.
2. On the new machine: `ragon-admin node join`, which setup also offers. It finds the primary, connects to its door, and sends its node id, its public key and a certificate request.
3. Both screens show the same short code. It is computed from both public keys and a fresh random number of each side, and each side has to fix its number before it sees the other's. A machine in the middle would show two different codes.
4. The admin compares and says yes on the primary; the person at the new machine says yes there.
5. The primary signs the node's certificate. Both keep the other's certificate and node id. From now on they use mutual TLS (C4).

Today's pairing (`node_pairing_v2`) has the request, the display code, the approval by an admin and the certificate. New are: the code comes from the keys and is no longer a random text; the last step, where the primary logs in to the node over SSH, goes; and each side's own yes.

- **S5.12.** Pairing MUST work with SSH switched off on both machines. Test: `tests/test_ragon_service_pairing.py::test_two_machines_pair_without_ssh`.
- **S5.13.** A machine in the middle MUST lead to two different codes, and no certificate is signed before both people said yes. Test: `tests/test_ragon_service_pairing.py::test_a_machine_in_the_middle_changes_the_code`.
- **S5.14.** A pairing request MUST end after 10 minutes, and at most 5 may be open at a time. Test: `tests/test_ragon_service_pairing.py::test_an_old_request_is_dead`.
- **S5.15.** `ragon-admin node remove` MUST take the certificate back at once: the next request of that peer is refused, also on an open connection. Test: `tests/test_ragon_service_pairing.py::test_a_removed_peer_is_refused_at_once`.
- **S5.16.** Nodes that were paired over SSH MUST be moved to this pairing by the update without a new code, over the old pairing and once; then their key line in `authorized_keys` is removed on both. Test: `tests/test_ragon_service_pairing.py::test_an_ssh_pairing_moves_over_once`.

The same mechanism pairs the stages of §13, with its own words on the screen.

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
- **S5.22.** The local face on 8000 is the only loopback port that is meant for users, and it MUST apply the sign-in rules of the door. Test: `tests/test_ragon_service_loopback.py::test_the_local_face_has_the_doors_rules`.

### 5.8 Copying a model

A machine that needs a model asks a peer for it (C6). The receiver pulls; the giver only answers.

1. `GET models/<name>` gives the list: each file with its size, its hash, and its pieces in order, each by its SHA-256.
2. The receiver writes the pieces it lacks to `models/incoming/`. Each piece is asked for by its hash, `GET chunks/<hash>`, several at a time.
3. A piece whose hash is wrong is thrown away and asked for again, at most three times.
4. When all pieces are there, each whole file is hashed again and compared with the list, and the list with the model registry of the installed release. Then the folder is moved into `models/` in one step.

A stopped copy goes on where it was, because the pieces that are there are known by their hash. A new version of a model fetches only the pieces that changed. The size of a piece is 16 MiB **(guess, to be measured on a 10 Gbit link)**.

- **S5.23.** A copy that was cut MUST go on without fetching a finished piece again. Test: `tests/test_ragon_service_model_sync.py::test_a_cut_copy_goes_on`.
- **S5.24.** A changed byte MUST never reach `models/`. Test: `tests/test_ragon_service_model_sync.py::test_a_changed_byte_is_refused`.
- **S5.25.** A peer MUST give only files of models in its registry, by hash, and no path of the disk. Test: `tests/test_ragon_service_model_sync.py::test_only_registered_models_are_given`.

The folder belongs to the service (A4), and one part of it, the copying part, may write there. The model server and every other part get it read-only by their confinement (S2.8).

- **S5.30.** Only the copying part and `ragon-admin` MUST be able to change `models/`. Test: `tests/test_ragon_service_model_sync.py::test_the_model_server_cannot_change_the_weights`.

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
| a peer (`node run` on another node) | the account that was named on this machine at pairing; by default the account of the person who said yes there |
| a person with a Ragon account, from a web page, a phone, an automation or Night Shift | the account of the machine that is bound to that Ragon account |
| the owner's Ragon account on a node with one user | the account that set the node up |
| a further Ragon account | its own account `ragon-acct-<id>`, as [AUTH §14.6](./DREAMFERENCE_AUTH.md) makes it today; it has no password and nobody signs in with it |

- **S6.1.** A job without a named account MUST be refused. It never falls back to the service account, to root or to another user. Test: `tests/test_ragon_service_jobs.py::test_a_job_without_an_account_is_refused`.
- **S6.2.** The binding of a Ragon account or a peer to an account of the machine MUST be made by an administrator with the password, and MUST NOT name root, SYSTEM or the service account. Test: `tests/test_ragon_service_jobs.py::test_only_an_administrator_binds_an_account`.

### 6.2 How a service without rights starts something as a user

The service account cannot become another user on any of the three systems, and it must not be able to. So the system does it. For each bound account the administrator's step installs one **job door**: a definition owned by root, with the account written in it.

| | Linux | Mac | Windows |
|---|---|---|---|
| Job door | `ragon-job-<uid>.socket` with `SocketUser=ragon`, `SocketMode=0600` [L1], and its service with `User=<account>` | a LaunchDaemon with `UserName` the account and a `Sockets` entry with `SockPathName`, `SockPathOwner` the service account and `SockPathMode` 0600 [M2] | a task of the Task Scheduler that runs as the account with the S4U logon, which stores no password [W2]; its rights let `NT SERVICE\ragon-node` run it, for which "file execute permission" on the task is enough [W2] |
| How the service uses it | it connects to the socket; the system starts the program as the account | the same | it runs the task; the program connects to a pipe of the service |
| Who else can | root | root | administrators and the account itself |

The program behind the door is `ragon job-run`, part of the release and owned by root. It takes only the number of a job, reads the job's record in `jobs/<account>/`, and checks it: the account is its own, the caps are not above those in the definition, the record is new. Then it starts the job in its sandbox.

*Not measured, each a* **(guess)** *until step 4 of §16:* that launchd starts a job of the system domain as a normal user who is not signed in, through a socket; that a job of an S4U task reaches the model server on loopback. Microsoft says such a task has "no access to either the network or encrypted files" [W2]; we read this as other machines that ask for the user's password, and not loopback. If it means loopback too, jobs on Windows stay with the account of today's `ragon-node-jobs`, and the document is changed before that is built.

- **S6.3.** The service account MUST NOT be able to start anything as a user except `ragon job-run`. Test: `tests/test_ragon_service_jobs.py::test_the_job_door_opens_for_one_program_only`.
- **S6.4.** A job MUST NOT be able to act as the service, read its folders, or use another account's job door. Test: `tests/test_ragon_service_jobs.py::test_a_job_cannot_reach_the_service`.

### 6.3 Caps and sandbox

- **S6.5.** Every job MUST have a memory cap, a time limit and a limit of processes; one without them is refused. The caps are in force from outside the job: on Linux in the unit (`MemoryMax`, `RuntimeMaxSec`, `TasksMax`), on the Mac by `ragon job-run`, which measures the job's memory each second as today, on Windows by a job object. Test: `tests/test_ragon_service_jobs.py::test_a_job_over_its_cap_ends`.
- **S6.6.** Every job MUST run in the sandbox of today: bubblewrap, Seatbelt or the Windows sandbox; the home hidden except for the job's own folder, no GPU, and no network when the air gap is on. Test: `tests/test_ragon_service_jobs.py::test_a_job_sees_only_its_folder`.
- **S6.7.** A job MUST go on when the connection of the sender ends, and MUST end when the service's stop, its limit or a cancel says so. Test: `tests/test_ragon_service_jobs.py::test_a_job_outlives_its_sender`.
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

- **S7.1.** The sidecars MUST listen on loopback only, on a node as well, and MUST be reached from other machines through the door. Test: `tests/test_ragon_service_sidecars.py::test_no_sidecar_is_on_the_network`.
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

NetBird's client can run without a network device and without rights: its netstack mode runs "the WireGuard stack to run entirely in userspace" and its rootless image "works without any privileges", good for incoming access, with outgoing connections only through its SOCKS proxy [N1]. The node needs exactly the incoming side. So:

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

- **S8.1.** Setup MUST ask for the administrator's password once at most, and MUST NOT keep, log or pass it on. Test: `tests/test_ragon_service_setup.py::test_one_password_and_it_is_not_kept`.
- **S8.2.** Setup MUST write a record of each thing before it makes it, as the Mac's install record does today, on all three systems. Test: `tests/test_ragon_service_setup.py::test_everything_made_is_in_the_record`.
- **S8.3.** A setup that fails or is stopped MUST leave the machine as it was, or finish when it is run again. Test: `tests/test_ragon_service_setup.py::test_a_stopped_setup_leaves_nothing_or_goes_on`.

### 8.2 Control

`ragon-admin` talks to the supervisor through a local socket, `run/control.sock`, or a named pipe. The system tells the supervisor which account is calling.

| What | Who |
|---|---|
| status, logs, version | everybody on the machine |
| start, stop, restart, a part on or off, pairing, a peer's removal, model of the registry on Mac and Windows | an administrator of the machine; no password, because the service itself does not change |
| install, update, going back, uninstall, an account's binding, what a container runs (S2.11) | an administrator with the password, because root's files change |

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
| 4 move | records and weights are renamed into the new folders where they are on the same disk, else copied and compared (§12 for weights) | inside the same folder | inside the same folder |
| 5 start and check | the door, the model server, a question that is answered, the parts that were on | the same | the same |
| 6 keep the way back | the old definitions and a list of what moved stay for one version | the same | the same |

What moves on Linux today: `~/.config/dreamference/node-id`, node settings and pairing keys; `~/.local/share/dreamference/` with the accounts, the forge and the cluster's certificates; `/var/lib/ragon-node-root/cluster-ca`; `/var/lib/ragon-signal*`; the remote access state; the weights. What stays with the user: `~/.ragon`, the Night Shift queue, the indexes, the mail service with its secret.

A machine is a node when the service is installed. `ragon` reads `node.json` in the service's folder instead of `~/.config/dreamference/node-id`.

- **S8.10.** The move MUST keep the node id, the certificates, the accounts, the peers, the forge's repositories and every bridge's link. Test: `tests/test_ragon_service_move.py::test_a_moved_node_is_the_same_node`.
- **S8.11.** A move that fails at any step MUST end with the old way running as before. Test: `tests/test_ragon_service_move.py::test_a_failed_move_restores_the_old_way`.
- **S8.12.** For one version, `ragon update --rollback` MUST bring the old way back with everything written since the move. The records are moved back, not replaced by an old copy; a format the old version cannot read refuses the step before anything changes. Test: `tests/test_ragon_service_move.py::test_the_way_back_keeps_new_records`.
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

