# FrontDoor: the primary is the one door of a cluster

**Status:** decided by the owner, 2026-12-22 (106 answers); the balancing is wired since item 10 of §7. **Release:** the MVP is a release gate of 0.9.12; the later stages are in §4. **Tracker:** ragon-tracker #1086.

**How to read this.** `[A12]` is answer 12 of the owner's question rounds of 2026-12-22. `[A0]` is the owner's ruling of the same day, before the rounds: a session returns to the node that holds its history, else the least loaded node; a node is never overfilled; when the primary is down, clients wait and the watchdog repairs it; nodes accept only the primary. `OP3` is open point 3 in §6: a question the answers do not settle. Where the text needs a value that is still open, it uses the recommended default and names the open point.
"Audit" is the read-only audit of 2026-12-22. Its file and line numbers are those of next/0.9.12 at commit 1ac256987e. A statement that something exists today cites it.

## 1. What it is

1. A cluster is one primary and any number of nodes.
2. Every client connects only to the primary: the terminal, the web page, the desktop app, the IDE extension, the phone bridges and other tools.
3. The primary has one name and one port for everything.
4. The primary checks who the user is. Nodes know nothing about users.
5. The primary chooses a node for each model request, forwards it and streams the answer back.
6. A conversation goes back to the node that holds its history. A new one goes to the least loaded node.
7. No node gets more work than it can run. When all are full, requests wait in a fair queue at the primary.
8. Nodes only compute the model. All agent work, files and commands stay on the primary or on the user's own computer.
9. A node accepts only its primary. When a node dies, the primary retries on another one.
10. A single machine is a primary with no nodes, and it uses the same code.

### 1.1 Terms

| Term | Meaning |
|---|---|
| **Primary** | The machine clients connect to. It holds the accounts, API keys, settings, folders and the certificate authority. It may also run the model. |
| **Node** | A machine that computes the model for one primary. It holds no user data and serves no client. |
| **Cluster** | A primary and its nodes. It has its own name. A node belongs to exactly one cluster. |
| **Client** | A terminal, desktop app or IDE extension on a user's computer. It serves nothing. |
| **Session** | One conversation. Its **history** is the state a node keeps so that the next request need not recompute it. |
| **Home** | The node that holds a session's history. |
| **Seat** | The right to run one request on a node now. A node has a fixed number of seats, its **cap** (OP2). |

Screens say "Primary" and "Nodes". A primary and its nodes are called a "cluster". "FrontDoor" is only the name of the feature. [A76, A77]

### 1.2 Answers that replace other answers

Only the right-hand column is in force.

| Subject | Earlier | In force |
|---|---|---|
| Where the 2 % / 20 ms bar is checked | A12, in the gate | A60: still the target, measured in the next release |
| Session table over a restart | A36, saved to disk | A64: next release; after a restart histories are recomputed once |
| Updates of nodes | A28, a command in the MVP | A66: next release; the MVP holds out a node with another version |
| Nodes page | A30, the full page | A67: a simple table and a drain button |
| Agent runs on nodes | the ruling of 2026-12-20 that runs may be placed on other nodes | A68, A84: never |
| "Stand-alone box" | A41, A59 | A96: read it as "a primary with no nodes" |
| A primary that becomes a node elsewhere | open in A96 | A104: the `join` command |

### 1.3 What happens to the existing specs

| Document | Kept | Changed or replaced |
|---|---|---|
| [SINGLE_ENDPOINT](./DREAMFERENCE_SINGLE_ENDPOINT.md) | the idea of one address (§1); streaming pass-through (§4.1); cancellation (§4.2); error shapes (§2.5); the hop is always encrypted (§5) | **Replaced:** placement and its score (§2.1, §2.2) by §2.4 here; the service key, forwarded user and source address (§5) by certificates; loopback access and `debug-direct` on a member (§5, S1.8) by "only the primary"; "no per-user limits" (§2.4) by a cap; the union of different models (§3) by one model per cluster; promotion in 1.0 (§6) by a later stage; the release plan (§12). **Open:** the reserved typing seat (OP9), the which-box header (OP37), no retry after the first byte (OP12), the forge staying direct (OP35), benchmark holds (OP31) |
| [BRIDGES_ON_PRIMARY](./DREAMFERENCE_RAGON_BRIDGES_ON_PRIMARY.md) | bridges start only on the primary; the refusal on a node; no move when the primary is down | **Replaced:** "a task from the phone may run anywhere" (§4): it runs on the primary. The role "single" (§1) becomes "a primary with no nodes" |
| [RAGON_REMOTE_ACCESS](./DREAMFERENCE_RAGON_REMOTE_ACCESS.md) | the overlay, the enrolment on the LAN, the rented box that reads nothing | **Changed:** it is set up on the primary only and leads only to the door; a node never listens on the overlay (§6 there says the overlay is one more interface of the model server) |
| [RAGON_REMOTE_SESSIONS](./DREAMFERENCE_RAGON_REMOTE_SESSIONS.md) | clients attach through the primary | **Replaced:** placing a session on another node (§7.2 there). Sessions run on the primary |
| [docs/dev/node.md](../docs/dev/node.md) | pairing and node management over SSH; model copy over the LAN | **Replaced:** the client's search for a node and its least-loaded pick, by "find the primary"; a node's own `ragon` using loopback; Night Shift and benchmark lanes that call a node directly |
| [docs/dev/accounts.md](../docs/dev/accounts.md) | the accounts service, sign-in, the certificate pinned at first contact | **Changed:** a client signs in at the primary directly; a node no longer forwards sign-in |
| [specs/README.md](./README.md) | the index | One new row for this spec. Its SINGLE_ENDPOINT row is out of date (audit, section 5) and is corrected with the docs work (§7, item 34) |

## 2. The MVP (0.9.12)

Every requirement has a number and can be tested. "Must" is meant literally.

**In the MVP through the primary:** model requests, the web page, the desktop app, sign-in and accounts. Search, the code index and files follow in the next stage. [A1] A terminal client needs only the model and sign-in from the primary. [A71]

### 2.1 Install roles

- **R1.** There are three kinds of install: primary, node and client. A client is a terminal, app or IDE extension only; it connects to a primary and serves nothing. [A96, A103]
- **R2.** In 0.9.13 the interactive script first asks node or client on eligible hardware when no role was supplied (OP26). Only a new node install then asks "First machine" or "Add to my cluster". The first makes a primary on Linux under R7 and selects work-alone on Mac and Windows under OP25. The second lists discovered primaries and pairs with the one the user chooses. If none are found, offer "First machine" interactively. An unattended new node uses `--yes --role node --node-mode first|join` (`-Yes -Role node -NodeMode first|join` in PowerShell). Join also takes `--primary <name>` (`-Primary <name>` in PowerShell) to select the existing primary and submits the ordinary pairing request. The primary admin still approves it. If inputs are missing, stop before changes. If the primary cannot be reached or pairing is refused, report it and keep the node unpaired. An unattended join never falls back to first-machine setup. [A99]
- **R3.** A primary with no nodes must need no extra step and show nothing of FrontDoor, except the quiet line "Add another machine to go faster" at its first run. It uses the same code, with a pool of one, and its door is always on. [A41, A96, A106]
- **R4.** An unpaired node, or a node whose primary is gone, only waits and shows how to pair. It serves no model and accepts no client. One command turns it into a primary. [A100]
- **R5.** `join` turns a primary into a node of another cluster. Its users and folders are archived on the box, untouched, and can be exported. Nothing is deleted. [A104]
- **R6.** If the old primary is gone and there is no backup, one command turns a node into a fresh, empty primary under the same cluster name. Nodes are paired again and accounts are created again. [A105]
- **R7.** In the MVP a cluster's primary runs on Linux (DGX Spark). [A45] Nodes may be any supported node platform that serves the same model. [A46] One-box installs on Mac and Windows are OP25.
- **R8.** The MVP must be proven with a primary and one node. [A4]

#### 2.1.1 Recommendation for the first machine

**R2 extension for 0.9.13 (#5572).** The first-machine choice is already
in `install.sh:1596,1630–1674` and `install.ps1:548–605`.
`dreamference/node/cluster_role.py:100–155` records the primary role.
The Ragon service draft §8.1 defines the service setup entry point.

At first-node setup on a machine eligible to be primary under R7, show
“The first node is the primary until an
administrator moves it. Choose a machine connected by cable that stays
on.” Show this before an interactive role confirmation or as a status
line on an unattended first-node setup. If the active network is Wi-Fi,
the machine is on battery, or both, add one sentence covering the
observed conditions. Use the actual active route and power state, rather
than the mere presence of adapters or a battery. Use only a bounded local
probe. If it is unsupported, times out or returns an unknown state,
show the general recommendation and proceed. Never add a confirmation,
change the role choice, or prevent setup on account of this advice.
Join, client-only and already configured installs omit the first-node
recommendation. The Mac and Windows work-alone paths omit this advice.

**Owner defaults.** Limit the advice to primary-capable installs and use
the wording above. Add “This machine is on Wi-Fi.”, “This machine is on
battery.” or “This machine is on Wi-Fi and on battery.” as applicable.

**Tests to write first.**

1. With an active wired route and AC, assert the recommendation appears
   before first-node confirmation and setup records the primary role.
2. With Wi-Fi on AC and with a wired route on battery, assert the matching
   sentence and successful setup. With both, assert one combined sentence.
3. Simulate an unknown route or probe timeout and assert successful
   unattended setup with the general status line. Assert omission on both
   Mac and Windows work-alone paths, and on join, client-only and repeated
   setup.

### 2.2 The door

- **R9.** The primary has one name and one port for everything. [A15] The port is 443. The name comes from discovery, for example `ragon.local`. The installer arranges the permission for the port. [A92]
- **R10.** Clients follow the primary by name and certificate, never by address. A changed address must not need a client change. [A48]
- **R11.** Browsing the network must show only primaries. A typed name or address also works. [A13] Each cluster has its own name, so two clusters can share a network. [A95]
- **R12.** Traffic on the network is HTTPS. The certificate comes from the primary's own authority. Loopback on the primary is plain. [A16, A42]
- **R13.** A client trusts the primary's certificate on first connect and remembers it. [A17] The MVP adds no further work or tests against impostors. [A55]
- **R14.** Other tools use the model API at `https://NAME/v1`. The old model port on the primary answers on loopback only. [A93] See OP23 for a primary with no nodes.
- **R15.** Other tools use the same door with an API key made in Admin. [A37] A key can do everything its user can do. [A94]
- **R16.** Remote access enters only at the primary. A node must never be reachable from outside. [A39]

### 2.3 Sign-in

- **R17.** Only the primary checks the user. It forwards a request with its own node credential. The forwarded request must carry no user name, user id, token or API key. [A18]
- **R18.** Accounts, API keys and settings exist only on the primary. A node holds no user data. [A72] Session histories are the exception, and R51 covers them.

### 2.4 Placement policy

The policy decides, for each model request, which node runs it and when. It is written so that two people who implement it get the same decisions from the same inputs. All of its state is on the primary.

#### 2.4.1 Inputs

| Symbol | Meaning | Source |
|---|---|---|
| `P` | the pool: every node that is Ready (§2.6), and the primary's own model `p` if it is loaded | [A5, A26] |
| `B` | the back-end nodes, `P` without `p` | [A70] |
| `C(n)` | the cap: seats of node `n`, measured per hardware tier against a speed floor; Admin may lower it | [A21], OP17 |
| `R(n)` | requests running on `n`, counted by the primary: forwarded, and not yet finished, failed or cancelled | [A7] |
| `Q(n)` | requests waiting at the primary for `n` as their home (rule 2b) | [A7] |
| `L(n) = R(n) + Q(n)` | the load of `n` | [A7], OP5 |
| `u(r)`, `s(r)` | the user and the session id of request `r`; `s(r)` may be missing | [A33, A34], OP14 |
| `k(r)` | the class of `r`: *interactive*, or *background* for Night Shift, automations and background work | [A23] |
| `a(r)` | the time `r` arrived; a retry keeps it | |
| `F(r)` | the nodes that already failed `r` | [A10] |
| `T` | the session table: session id to home node | [A33] |
| `f(r)` | for a request without a session id: the fingerprint of its conversation's start, scoped by the user. The start is everything before the model's first answer: the system prompt and the first messages of the user, whole. Missing when the body has no message of the user | [A34] |
| `T_f` | the table of starts: `f(r)` to the node that had it last | [A34] |

| Parameter | Meaning | Value |
|---|---|---|
| `W_home` | how long a request waits for a busy home | "briefly" [A6]; default 5 s, OP1 |
| `W_queue(k)` | the longest wait in the queue | about 2 min interactive, longer for background [A50]; OP10 |
| `K` | the cap on parallel sessions of one user, one number in Admin | [A19]; OP3 |
| `W_up` | the wait after which a background request counts as interactive | default 60 s, OP8 |
| `S` | seats per node kept free of background work | default 1 where `C(n) >= 3`, else 0; OP9 |

A request **fits** node `n` if `n` is in `P`, `n` is not in `F(r)`, and the request's length is within the node's limit (OP15). A node **has a seat** for `r` if `R(n) < C(n)`; for a background request, if `R(n) < C(n) - S`.

#### 2.4.2 Where a request goes

For one request `r`, the first rule that applies decides:

1. **User cap.** If `u(r)` already has `K` sessions running, `r` waits. [A19]
2. **History first.** Let `h = T[s(r)]`, if there is one and `r` fits it. [A0, A33]
   - a. If `h` has a seat, `r` goes to `h`.
   - b. If `h` has no seat and `r` has waited for `h` less than `W_home`, `r` keeps waiting for `h` only. [A6]
   - c. Otherwise go on. The session moves, and the new node recomputes its history. [A6]
3. **Least loaded back-end node.** Take the nodes of `B` that `r` fits and that have a seat. If there are any, `r` goes to the one with the smallest `L(n)`. [A0, A7]
   Ties are broken in this order (OP4): most free seats `C(n) - R(n)`; the node that was given a request longest ago; the smallest node id.
4. **The primary's model last.** If `r` fits `p` and `p` has a seat, `r` goes to `p`. [A70]
5. **Queue.** Otherwise `r` waits. Its position is shown. [A20]

If `h` is not in `P` (down, draining, held out or removed), rule 2 does not apply and there is no wait for it. [A10, A32] If `h` is `p`, rule 2 still applies: history first is placed above primary last (OP6). A request without a session id has the home `T_f[f(r)]` if it is a later turn of its conversation, that is, if an answer of the model follows the start. [A34] A first turn has no history anywhere: it has no home and starts at rule 3, so conversations that begin alike spread over the nodes. They share an entry of `T_f`, so a later turn may go to the node of another one and recompute its history there; the answer is right in any case. The fingerprint stays on the primary: an engine binds one session to a key, and this is not one.

A fork whose own session has no home yet goes to its parent's node, if it fits that node and the node has a seat. It never waits for one: without a seat there it starts at rule 3, and the node it gets computes the history. The client names the parent's thread in its turn metadata (`forked_from_thread_id`); a sub-agent's request names none and is placed like a new session. [A35]

#### 2.4.3 Who goes next

All waiting requests are in one queue at the primary. The primary runs the queue when a request arrives, when a seat becomes free, when a node changes state and when a timer of rule 2b or `W_up` ends. It looks at the waiting requests in this order:

1. interactive before background [A23]; a background request that has waited `W_up` counts as interactive (OP8);
2. within a class, the user who was served longest ago; a user never served comes first, and equal users are ordered by their oldest waiting request (fair share between users [A22], OP7);
3. within a user, the oldest `a(r)` first.

The first request in this order that §2.4.2 can send now is sent. A request that must wait does not block the ones behind it. The primary repeats this until no waiting request can be sent.

```text
on event:                                      # arrival, free seat, node state, timer
  repeat:
    for r in waiting, ordered by (class(r), last_served(u(r)), oldest_wait(u(r)), a(r)):
      n = choose(r)
      if n != none:
        remove r from waiting;  R(n) += 1
        last_served(u(r)) = now;  last_given(n) = now
        if s(r) exists: T[s(r)] = n
        else if f(r) exists: T_f[f(r)] = n
        forward(r, n);  break
    if nothing was sent: stop

choose(r):
  if running_sessions(u(r)) >= K:                       return none     # rule 1
  h = T.get(s(r)) if s(r) exists
      else T_f.get(f(r)) if r is a later turn
  if h exists and fits(r, h):
    if seat(r, h):                                      return h        # rule 2a
    if waited_for_home(r) < W_home:                     return none     # rule 2b
  else if r is of a fork, g = T.get(parent(s(r))), fits(r, g) and seat(r, g): return g   # A35
  N = { n in B : fits(r, n) and seat(r, n) }
  if N is not empty:
    return min N by ( L(n), -(C(n) - R(n)), last_given(n), id(n) )      # rule 3
  if p in P and fits(r, p) and seat(r, p):              return p        # rule 4
  return none                                                           # rule 5
```

`running_sessions(u)` does not count the session of `r` itself; a request without a session id counts as a session of its own. `now` is a counter, so no two events have the same time. `waited_for_home(r)` starts when `r` first finds its home full. When `W_queue(k)` ends, `r` leaves the queue with a clear error. [A20]

#### 2.4.4 The session table

- **R66.** An entry is written when a request is sent to a node. It is dropped when the node reports that it dropped the history, and when the node is removed. [A33, A91] An entry of `T_f` is written in the same way. A node does not know the fingerprint, so no report names one: the entry goes when the node reports that it dropped all its histories and when the node is removed. If the node dropped only this history, the next turn recomputes it there. The two tables have a size limit each, so requests that never come back push no session out.
- **R67.** A node keeps an idle history until it needs the memory. It then drops the one that has been idle longest, and tells the primary. [A91]
- **R68.** In the MVP the table is in memory only. After a restart of the primary it is empty, and each history is recomputed once. [A64]
- **R69.** A moved session keeps the same model and settings. Small differences in wording are accepted. [A90]
- **R70.** Entries belong to one user. The same session id from two users gives two entries. (Follows from A18: only the primary knows the user.)

#### 2.4.5 Properties to test

- **R19 (never overfill).** No request is sent to a node with `R(n) >= C(n)`. If Admin lowers a cap below the number of running requests, those finish and nothing new is sent until a seat is free. [A0]
- **R20 (history first).** When a request is sent and its home fits it and has a seat, it goes to its home. [A0, A33]
- **R21 (wait, then move).** A request waits for a busy home for at most `W_home`; after that it may go to any node. [A6]
- **R22 (least loaded).** When a request that is not sent to its home goes to a back-end node, no other back-end node that it fits and that has a seat has a smaller `L(n)`. [A0, A7]
- **R23 (primary last).** A request that is not sent to its home never goes to the primary's model while a back-end node that it fits has a seat. [A70]
- **R24 (no idle seat).** No request below its user's cap waits longer than `W_home` while a node that it fits has a seat for it. (Follows from A6 and rules 2 to 4.)
- **R25 (fair share).** Between two requests sent for one user, every other user who had a request of the same class that could be sent the whole time is served at least once. [A22]
- **R26 (user cap).** No request is sent that would give its user more than `K` running sessions. [A19]
- **R27 (repeatable).** The same events in the same order, with the same clock, give the same decisions. (Needed for A79, a policy precise enough for a paper.)

Rule 3 weights the load with the speed reading of the self-test: the smallest `(L(n) + 1) / v(n)`. [A8, OP42] A node without a reading counts as fast as the slowest one that has one; nodes of equal speed, and nodes that all have no reading, are placed by `L(n)` as in §2.4.2.

#### 2.4.6 The queue as users see it

- **R28.** While a request waits because all nodes are full, the user sees its position. After the time limit the user gets a clear error. [A20] How the position reaches each client is OP18.
- **R29.** A normal user sees nothing else about nodes. [A31]
- **R30.** A running answer has no time limit. Only the queue wait and a stalled node have limits. [A50]
- **R31.** When a client disconnects during an answer, the primary cancels it and the node stops generating at once. Its seat becomes free. [A49]

#### 2.4.7 Models and the primary's own model

- **R32.** All nodes serve the same model. [A8] Any build of the model that is shipped as supported may join the pool. A home-made build may not. [A89]
- **R33.** The primary runs a model too: it is a full node plus the door. [A5] A primary below the full hardware tier loads no model while it has healthy nodes. It loads one only when it is alone. [A43, A88] See OP38.
- **R34.** The advisor is a back-end pool of its own, reached through the primary. This is in the MVP only if the advisor ships in 0.9.12. [A24]

### 2.5 The link between primary and node

- **R35.** The link is mutual TLS on the LAN. The primary issues the node's certificate at pairing. The node port accepts only the primary's certificate. [A9, A25]
- **R36.** The node's own service enforces this. The firewall is not changed. [A57] It covers all of Ragon's own ports on a node. SSH stays for the admin and the primary. [A40]
- **R37.** The certificate authority's key is on the primary in a file that only root can read. It is part of the backup. [A75]
- **R38.** The cluster backup covers the Linux primary's accounts, folders, settings and certificate authority. [A74] Members can be rebuilt from the primary. From 0.9.13 a Mac or Windows member can also back up its local settings, threads and node keys, and a work-alone native node can back up its local accounts as well. This uses [Admin UI §7.18](DREAMFERENCE_RAGON_ADMIN_UI.md#718-native-mac-and-windows-node-backups-6051) and carries no cluster authority. Moving the primary to another box is a documented restore from backup. [A47] Each client asks once whether to trust the new box, also under the restored authority (OP24).

### 2.6 Nodes: joining, holding out, draining, removing

| State | Gets new requests | How it is entered | How it is left |
|---|---|---|---|
| Unpaired | no | fresh install as a node; removal; its primary is gone | pairing, or the command of R4 |
| Testing | no | pairing | the self-test passes or fails |
| Ready | yes | the self-test passes; three good checks after Down; a drain is cancelled | any row below |
| Held out | no | the self-test fails, or the version differs from the primary's | the cause is fixed and the self-test passes |
| Draining | no | the drain button | an admin ends the drain |
| Down | no | §2.7 | three good checks in a row |

- **R39.** A node is added by the pairing decided on 2026-12-21. Pairing also issues the certificate. [A25]
- **R40.** The primary copies the model files to a new node over the LAN. The node needs no internet. [A29]
- **R41.** A node joins the pool only after an automatic self-test: version, model, a short generation and a speed reading. [A26]
- **R42.** A node with another version than the primary is held out until it is updated, and the Nodes page says so. The primary does not update nodes in the MVP. [A27, A66]
- **R43.** Draining a node lets its current answers finish. The next requests of its sessions go to other nodes. [A32]
- **R44.** Removing a node revokes its certificate at once and wipes the cluster's secrets on it. [A56] It becomes an unpaired node (OP39).

### 2.7 Failures

- **R45.** If a node dies, the primary retries the request on another node by itself. The user does not have to act, also when the answer had already begun. [A10, A64] What the client sees in that case is OP12.
- **R46.** A dead node is noticed within 10 s, by light checks and by failed requests. It comes back after three good checks. [A11]
- **R47.** If the primary is down, clients wait and say why. No other machine stands in, and no client falls back to a node. The primary's watchdog (tracker #164) repairs it. [A0]

The schedule of the checks is OP41.

### 2.8 Where agent work runs

- **R48.** Nodes only compute the model. No agent run is placed on a node, now or later. [A68, A84]

| Client | Agent, commands and file edits run on | The model is reached |
|---|---|---|
| Web page | the primary [A2] | from the primary |
| Phone bridges | the primary; bridges run only there [A38] | from the primary |
| Terminal | the user's computer [A3] | through the door |
| IDE extension | the user's computer [A87] | through the door |
| Desktop app | the user chooses: this computer or the primary [A86] | through the door |
| Night Shift, benchmark runs | the primary [A85] | by placement, at lower priority for Night Shift [A23] |
| Automations and background work | the primary, or the user's own computer if the user chose that (ruling of 2026-12-07); never a node [A84] | by placement, at lower priority [A23] |
| Other tools | wherever the tool runs [A37] | through the door, with an API key |

- **R49.** The number of agent runs on the primary has a cap. Further runs wait in a queue. The existing memory checks protect the machine. [A69]

### 2.9 Privacy, air gap, logging

- **R50.** With the air gap on, traffic inside the cluster stays allowed. Nothing leaves the cluster. [A53] The egress audit covers the primary only. [A54]
- **R51.** Session histories may be on a node's SSD. They are encrypted, and the primary holds the key. [A73] The release is OP34.
- **R52.** The primary logs routing facts only: time, user, session id, node, tokens, duration and outcome. The log is local. It never holds content. [A51]
- **R53.** Usage per user is counted and shown in Admin, without billing. [A52] The display may slip. [A65]

### 2.10 The Nodes page in Admin

- **R54.** A simple table: state, version, sessions, last error, and a drain button. [A67] The page also carries the one-click pairing of R57. [A102]
- **R55.** Admin holds the number `K` for all users [A19], can lower a node's cap [A21] and makes API keys [A37].

### 2.11 Upgrade from 0.9.11

- **R56.** One box becomes a primary by itself. Its address moves to the new door, with a notice. [A101]
- **R57.** With several boxes, the one that holds the accounts becomes the primary. The others keep running the old way until the admin pairs each from the primary's Admin page, with one click each. Then they accept only the primary. [A102]
- **R58.** The ports of a back-end node close by themselves, and a notice says what changed. [A58] This happens when the box is paired (OP40).
- **R59.** A client older than 0.9.12 that calls a locked node is refused with a clear message that names the primary. The installer updates the client's setting when it can. [A14]
- **R60.** The docs of 0.9.12 are one user page, one admin page and a note on the changed API address. [A97] The release announces the feature as a headline, with a FrontDoor docs page. [A78]

### 2.12 The test bar of the MVP

This is the whole bar. Nothing else is required before the MVP ships.

- **R61.** Real two-box end-to-end tests pass. Failure drills, the overhead measurement and the soak are in the next release. [A60]
- **R62.** A quality check of the benchmarks passes, run through the door only. Throughput scaling is in the next release. [A61]
- **R63.** These three work and have automated tests; their drills are in the next release: retry on another node when one dies; the queue with its position when all are full; the cap per user. [A64]

### 2.13 Rollout

- **R64.** Dogfood runs on two boxes first, then on the whole fleet. [A62]
- **R65.** If the MVP is late, 0.9.12 waits for it. [A63]

## 3. What may slip

These four may move to the next release if the date is threatened. [A65] Nothing else may.

| May slip | The full behaviour | The MVP without it |
|---|---|---|
| Routing without a session id | match by a fingerprint of the conversation's start; use its node as the home [A34]. Built (§2.4.2) | rule 3: least loaded |
| Forks | a fork goes to its parent's node while that has room, else to another node [A35]. Built (§2.4.2) | a fork is placed like a new session |
| Speed weighting | nodes are weighted by speed [A8]: the formula is OP42 | nodes count as equal |
| Usage numbers in Admin | usage per user is shown [A52] | not shown |

[A81] lists the first three for the stage after next. OP16 asks which holds.

## 4. Later stages

### 4.1 Stage 2: the next release [A80]

- **Proofs:** failure drills, the overhead measurement and the soak.
- **More through the primary:** search, the code index and files.
- **Updates driven by the primary:** one node at a time: drain, update, test, return. [A28]
- **Mac and Windows primaries.**

Other answers also put these in the next release: the session table saved over restarts [A64] and throughput scaling [A61]. Charts and speed on the Nodes page [A67] and the node side of the egress audit [A54] are "later", without a release.

### 4.2 Stage 3: after that [A81]

- **Holdfast:** a session resumes on another node without recomputing.
- **Better placement:** forks, fingerprints and speed weighting (§3).
- **Cloud node:** as a back end or as the primary. [A44]
- **Promotion:** a guided command that makes another box the primary. [A47]

### 4.3 Without a stage, and after 1.0

- **Several models in one cluster:** later; the primary routes by the requested model. [A82]
- **A second primary on stand-by:** planned for after 1.0. [A83]

## 5. Claims to measure

The spec is meant to carry over into a paper. [A79] No number below has been measured yet. All of it is planned for the next release, except the sessions per tier, which set `C(n)`, and the quality check, which the MVP needs. [A21, A60, A61]

| # | Claim | Target | How |
|---|---|---|---|
| M1 | Throughput grows with nodes | none set | the same mix of sessions through the door with 1, 2 and 4 machines computing the model; output tokens per second of the whole cluster; the primary's own model is named as in or out of the count |
| M2 | The door costs little speed | under 2 % [A12, A60] | one session on one node: tokens per second through the door against the same node called on its own link; paired runs |
| M3 | The door adds little delay | under 20 ms to the first token [A12, A60] | the same pairs; the difference in time to the first token, as median and 99th percentile |
| M4 | Each tier runs a known number of sessions | the largest number above the speed floor [A21] | for each hardware tier, raise the number of parallel sessions until the speed per session falls below the floor |
| M5 | Quality is the same through the door | within the accepted band of the quality check | the benchmark quality check, through the door only [A61] |
| M6 | A dead node is noticed and replaced | noticed within 10 s [A11] | stop a node under load; time until Down; requests that finish without user action |
| M7 | History first pays | none set | the share of prompt tokens reused, and the time to the first token, with rule 2 on and off |
| M8 | Shares are fair | R25 | one user with many requests against one with few; waiting time of each |

Report for every run: machines and tiers, `C(n)`, `K`, `W_home`, the model build, the version, the mix of sessions, the number of runs and the spread.

### 5.1 Fixed release network benchmarks and hold rule

**0.9.13 requirement (#5569).** M2 and M3 already define the FrontDoor
budgets. The gate forwards model requests
(`dreamference/vllm_server/model_gate_service.py:291,4281`).
Model sync uses `dreamference/node/node_model_sync.py:63` and
`ragon-rs/model-transfer/src/lib.rs:126`. Today the stage link exchanges a
hello in `dreamference/advisor/stage_hello.py:51`. Follow the Ragon service
draft §§5.8 and 13.5–13.8 for future sync and link transports.

| Fixed case | Measure through the normal product path | Hold on |
| --- | --- | --- |
| FrontDoor on one serving node, paired against direct on that node | Time to first emitted token and steady output tokens/s. Measure the same streamed requests in both arms. | M2 or M3 misses its budget. Apply M3 to median and p99. Also hold on a degradation against the paired release as defined below. |
| Model sync between two nodes | Wall time from sync start to verified bytes ready on the target, and effective MiB/s. Use a fixed model, a clean destination and verify the snapshot manifest after every copy. | A failed or invalid copy, or a degradation against the paired release. |
| Engine link between two machines | Elapsed time and useful bytes/s for the declared fixed stage-frame workload between paired stages. Record the negotiated transport and verify all frames. | Incomplete or wrong frames, or a degradation against the paired release. |

Register the rows, payloads, network class, warm-up, sample counts, timeout,
statistics and hold rule in the #5296 gate manifest before the first
counted run. Use the same pair of machines, link and direction, and
matched serving configuration for the candidate and last release. Alternate
arms. Default to 200 timed requests per FrontDoor arm after warm-up, and
five complete copies or link workloads per arm. Record the median and
spread for all rows, with p99 for first-token latency. Record build and
model pins, transport, workload hash and independent run IDs. Capture
counters as in [OBSERVABILITY §1.1](DREAMFERENCE_OBSERVABILITY.md#11-local-counters-beside-benchmark-results).

**Owner decision pending:** approve the tolerance for release-to-release
changes. Until changed before a run, hold if either FrontDoor overhead
statistic rises beyond the preceding release by more than the baseline's
own repeat-run spread, or if median sync/link elapsed time increases or
throughput decreases by more than the corresponding baseline spread.
Measure the spread as the range across three matched baseline blocks of
the declared statistic, pinned before looking at the candidate. Keep
the absolute M2/M3 budgets even when the baseline already misses them.
An absent comparable baseline, invalid arm, changed workload, premature
timeout or changed build pin leaves the gate held with a specific reason.
When an earlier release lacks a comparable row, record that fact and take
the baseline question through #5296's recorded owner decision. Publish the
paired release rows and hold reason with the other release verdicts.

**Tests to write first.**

1. Run each declared row with small fixed fixtures. Assert units, both
   release build pins, warm-up exclusion, paired result fields and
   successful sync and link integrity checks.
2. Feed paired results on both sides of each absolute and relative hold
   threshold. Check that the release gate reports the specific row and
   refuses to proceed when any row holds.
3. Omit a row or baseline, change its build or workload, interrupt a copy,
   and inject a frame error. Assert each result is refused. Complete
   matched results inside all budgets pass.

## 6. Open points

Each is one question with a recommended default. The text above uses the defaults. "Existing" means a constant in `dreamference/node/group_endpoint/`, which is written but used by nothing (audit, section 4).

**Placement**

| # | Question | Recommended default |
|---|---|---|
| OP1 | How long is "wait briefly" for a busy home? | 5 s (existing) |
| OP2 | What takes a seat: a running request, or a session also while it is idle? | A running request. Parallel requests of one session take one seat each. Idle histories take none |
| OP3 | What is the first value of the per-user cap, and does a request over it wait or fail? | It waits in the queue. Start with 4, which is a guess to check in dogfood |
| OP4 | How is a tie between equally loaded nodes broken? | Most free seats, then the node given a request longest ago, then the smallest id |
| OP5 | The ruling before the rounds said "most free capacity"; A7 counts running and queued requests. Which one ranks nodes with different caps? | A7, the later one; free capacity breaks ties |
| OP6 | A session's home is the primary's own model and a node is free. Does history first (A0) beat primary last (A70)? | Yes. A move would recompute the history |
| OP7 | Does "fair share" mean users take turns, or equal tokens over time? | They take turns, one request each (existing) |
| OP8 | Can background work wait forever behind interactive work? | No. After 60 s it counts as interactive (existing) |
| OP9 | Does the ruling of 2026-11-24, one seat kept for typing on nodes with three or more, still hold? | Yes. The answers do not withdraw it, and it is written already |
| OP10 | What are the exact limits on the queue wait? *(listed by the owner)* | 120 s interactive, 30 min background |
| OP11 | When does a node count as stalled? | The node sends a progress mark while it reads the prompt; 30 s without a mark or a token means stalled. It is then treated as dead for that request |
| OP12 | A node dies after part of the answer was shown. What does the client see? | The primary ends the stream with an error that can be retried; Ragon's clients drop the partial answer and send again by themselves; the request goes to another node. No tool call can run twice. Other tools see the error. Before the first token, the primary retries and nobody notices |
| OP13 | How many times is one request retried? | Once, then a clear error |
| OP14 | Which field is the session id? | Check first what the real client sends (§7, item 1). Until then the order in the existing `session_key.py` |
| OP15 | Nodes of different size may accept different lengths. May a request go only where it fits? | Yes. If it fits no node, a clear error with the largest length |
| OP16 | A65 lets fingerprints, forks and speed weighting slip; A81 lists them for stage 3. Are they built for the MVP at all? | No. Plan them for stage 3 and build the MVP without them. Routing by fingerprint and forks are built (§2.4.2) |
| OP17 | What are the caps per tier? *(listed by the owner)* | To be measured (M4). Until then the session count each tier's recipe uses today |
| OP18 | How does the queue position reach a client without starting the answer? | Ragon's clients ask a small status route on the door while they wait. Other tools only wait |
| OP42 | If speed weighting is built, how does speed enter rule 3? | The smallest `(L(n) + 1) / v(n)`, where `v(n)` is the speed reading of the self-test |

**Door and trust**

| # | Question | Recommended default |
|---|---|---|
| OP19 | How is port 443 permitted on each platform? *(listed by the owner)* | Linux: a system socket set up in the installer's one administrator step. Mac and Windows: decided with their primaries in stage 2 |
| OP20 | What happens when the chosen cluster name is taken on the network? | The installer sees it and asks for another; the first suggestion is `ragon` |
| OP21 | How do other tools come to trust the primary's certificate? | Admin offers the authority's certificate as a download, with one line per common tool |
| OP22 | Search moves in the next stage (A1), but a node's ports close now (A40, A58). Where does a client's search go in 0.9.12? | To the primary's own search service on its present port. Node search ports close. That port is the one exception to R9 until stage 2 |
| OP23 | On a primary with no nodes, A59 keeps the model port open on the network with an optional key; A93 says loopback only. Which holds? | The port: A93 and A101, so the door replaces it. The key: A59, so it stays optional while there are no nodes |
| OP24 | A fresh primary under the old cluster name (R6) has a new certificate. What do old clients do? | They stop, say the primary was replaced, and ask once whether to trust the new one. The same when another node answers at the known name under the same authority: a restore on another box, or a former primary that is on again |

**Install and upgrade**

| # | Question | Recommended default |
|---|---|---|
| OP25 | A one-box Mac or Windows install becomes a primary (A101), but Mac and Windows primaries come in stage 2 (A45). What do these boxes do in 0.9.12? | They keep working alone as today. They can be nodes. They cannot have nodes until stage 2 |
| OP26 | How is a client chosen? (A99, A103) | In 0.9.13 client packages and client-only hardware select client automatically. On node-capable hardware the script takes `--role client\|node` or asks for the role first. Only new node installs continue to the setup choice in R2. |
| OP27 | What happens to a primary's users and folders when it becomes a node? *(listed by the owner)* | Settled by A104: archived on the box, exportable, nothing deleted |
| OP28 | A30 has a remove button, A67 names only drain. How is a node removed in the MVP, and are its running answers cut? | By a command on the primary. Removal is immediate; running answers are retried elsewhere (R45). For a quiet removal, drain first |
| OP29 | May an upgraded box stay unpaired and serve the old way for ever (R57)? | Yes in 0.9.12, with a reminder in Admin |
| OP40 | A58 closes node ports automatically at the upgrade; A102 lets a box run the old way until it is paired. When do the ports close? | At pairing, with the notice of A58 |

**Operation**

| # | Question | Recommended default |
|---|---|---|
| OP30 | How long do clients wait when the primary is down? | An interactive client waits until the user stops it. An unattended run waits up to its own time limit |
| OP31 | A benchmark or another GPU job holds a node. How does placement treat it? | Like a draining node. A hold on the primary covers only the primary's own model, not the door |
| OP32 | Admins can today send a job or a Night Shift task to a named node over SSH. Does that stay? | Plain admin jobs stay. Night Shift tasks on a node are refused, because that is agent work (R48) |
| OP33 | What is the cap on agent runs on the primary? | The number the existing memory checks allow, with a lower limit in Admin |
| OP34 | Is the encryption of histories on SSDs part of the MVP? | It ships with the first release in which a node writes histories to its SSD. Nothing is written there unencrypted |
| OP35 | Git goes directly to the machine that hosts the forge. Does that stay? | Yes, and the primary is that machine |
| OP36 | If usage numbers slip, when do they come? | The next release |
| OP37 | Does the header that lets an admin name a node (ruling of 2026-11-24) stay? | Yes, for admins only. The measurements of §5 need it |
| OP38 | A small primary loads a model when its last node dies, which takes longer than the queue wait. Is this needed in the MVP? | No. The MVP's only primary platform is full tier. Build it with the primaries of stage 2 |
| OP39 | A56 says a removed node returns to a stand-alone box; A96 says there are none. What does it become? | An unpaired node, as in A100 |
| OP41 | How often is a node checked, so that a dead one is noticed within 10 s (A11)? | Every 3 s, with a 2 s limit; Down after two failed checks in a row; a failed request starts a check at once |

## 7. Work breakdown for the MVP

Sizes are those of the audit: S is half a working day, M is 1, L is 2. "Audit n" is row n of the audit's work list. Sizes without an audit row are estimates made here. All are children of ragon-tracker #1086; every "tracker" number here is in that repository. The work is in the node area, with its own lead and two builders, under the review rule for non-engine work. [A98] The order is the build order; items without a dependency can start now.

**The order that must not change:** item 24, which closes the nodes, comes after clients use only the primary (item 15). Otherwise every client is locked out.

| # | Issue | Size | Depends on | Existing code it changes | State today |
|---|---|---|---|---|---|
| 1 | Find out which session id the real clients send | M | – | `group_endpoint/session_key.py` | written, not wired; audit 4 |
| 2 | Placement policy and queue as in §2.4, with tests R19 to R27 | L | – | `group_endpoint/placement.py`, `sticky_table.py`, `wait_queue.py` | written to older rules, not wired |
| 3 | Signal refuses to start on a node | S | – | `ragon-rs/signal`, `ragon-rs/src/signal.rs` | missing; audit 11 |
| 4 | Admin's drain and node settings are saved once, where the gate reads them | S | – | `cluster_index_actions.py:51,139,577`, `model_gate.py:40,190,202` | wrong folder; audit 16 |
| 5 | Agent work stays on the primary: no session, cloud task, automation or Night Shift task is placed on a node | M | – | `model_gate_service.py:1599,2461`, `model_gate_placement.py:344`, `web/src/automations.rs:522`, `node_lanes.py:88` | today it can be placed there; replaces audit 17 and part of audit 10 |
| 6 | The cluster's certificate authority; pairing issues the node's certificate; mutual TLS | L | – | `node_pairing.py:5` | pairing over SSH exists, certificates missing; audit 6; tracker #367, #369, #370, #371 |
| 7 | A node reports load, state, version and dropped histories | M | 6 | `group_endpoint/load.py`, the model server's session store | load written, not wired; the report of dropped histories is not covered by the audit; audit 1 |
| 8 | Health checks and node states: Down within 10 s, back after three, drain | M | 4, 7 | `model_gate_service.py` | missing; audit 1, 19 |
| 9 | Forward a request to a node: streaming, cancel, retry | L | 6 | `model_gate_service.py:1244` | missing: one fixed connection to the own engine; audit 2 |
| 10 | The gate uses policy, session table and forwarding | M + S + S | 1, 2, 8, 9 | `model_gate_service.py:345,1244` | missing; audit 3 |
| 11 | Per-user cap, queue limits and clear errors | S | 10 | `group_endpoint/errors.py`, `wait_queue.py` | errors and queue written, not wired; cap missing |
| 12 | The door: port 443, cluster name, HTTPS, web page, sign-in and `/v1` on one port; the model port on loopback only | L | 6 | `model_gate.py`, `ragon-rs/web` | web page and accounts are on the primary, on separate ports |
| 13 | Discovery shows only primaries, with the cluster name | S | 12 | the node advert, `ragon-rs/src/node.rs` | today every node is shown |
| 14 | Trust on first connect in every client | M | 12 | `ragon-rs/src/auth/pin.rs` | pinning at first contact exists for nodes (docs/dev/accounts.md); not covered by the audit |
| 15 | Clients use only the primary: terminal, desktop app, IDE extension, and a `ragon` on a node | L | 12, 13, 14 | `ragon-rs/src/node.rs:228,234,315,785`, `desktop/electron/src/server.ts:78`, `nodes.ts:124`, `ide/vscode/src/node.ts:130` | missing; audit 7 |
| 16 | API keys made in Admin work at `/v1` with all rights of the user | S | 12 | the accounts service | keys exist (docs/dev/accounts.md); not covered by the audit |
| 17 | Night Shift, automations and benchmark runs use the primary's address, in the background class | M | 5, 10 | `node_lanes.py:88`, `automations-sched/src/host.rs:189` | missing; audit 10 |
| 18 | The queue position in Ragon's clients | M | 10, 15 | clients, the door | missing |
| 19 | The primary is down: clients wait and say why | S | 15 | the launcher | missing; audit 14; repair is tracker #164 |
| 20 | The installer's question, and the three kinds of install | L | 6, 12 | the installer | missing |
| 21 | The unpaired node; the commands "become a primary" and `join` with the archive | L | 6, 20 | `accounts_admin.py`, `node_settings.py` | missing |
| 22 | Self-test, model copy at pairing, hold-out by version and build | M | 8, 9 | `node sync-model` | the copy exists (docs/dev/node.md); the test is missing |
| 23 | Remove a node: revoke its certificate, wipe the secrets | M | 6, 8 | `node_serve.py:103` | missing; part of audit 19 |
| 24 | A node accepts only the primary, on all of Ragon's ports | M | 9, 10, 15, 17 | `model_gate_service.py:2163`, `web/src/primary_only.rs`, the search service | missing: any signed-in client is served and search needs no sign-in; audit 8 and the closing part of audit 9 |
| 25 | The Nodes page: table, drain, one-click pairing, caps | M | 8, 22 | `admin/fleet.py:58,286` | actions on several nodes exist; the page is missing; tracker #371 |
| 26 | A cap and a queue for agent runs on the primary | M | 5 | the existing memory checks | not covered by the audit |
| 27 | Holds: a benchmark or GPU job on a node moves traffic; on the primary it leaves the door open | S + M + M | 8, 10 | `model_gate_service.py` | missing; audit 13; depends on OP31 |
| 28 | The advisor through the primary, only if it ships in 0.9.12 | M | 9 | `ragon-rs/advise/src/resolve.rs:1`, `client.rs:58` | built (#1122): `advisor_pool.py`, `advisor_link_server.py`, `ragon-rs/src/advise/door.rs`; the check on two real machines is open |
| 29 | The routing log | S | 10 | the gate's request line | missing |
| 30 | Egress audit and air gap on the primary | S | 9 | `egress_audit.py:1025` | the audit exists; the cluster's connections are not declared |
| 31 | The backup holds the certificate authority; restoring on another box is documented | S | 6 | the primary's backup | not covered by the audit |
| 32 | The upgrade from 0.9.11: one box, several boxes, notices, the message to old clients | L | 15, 20, 24, 25 | the installer, `ragon update` | missing; audit 15 |
| 33 | Two-box end-to-end tests, and the quality check through the door | L | all above | – | missing; audit 18 without the delay measurement |
| 34 | Docs: a user page, an admin page, the API note; correct the pages that contradict this spec | S | 15, 25 | `docs/nodes/connect.md`, `remote-sessions.md`, `remote.md`, `specs/README.md:24` | wrong today (audit, section 5); audit 19 |
| 35 | Measure the seats per hardware tier against the speed floor (M4) | M per tier | – | – | missing; needs machine time; can start now, needed before item 33 |
| 36 | Routing without a session id, by a fingerprint of the start | M | 10 | `group_endpoint/session_key.py`, `group_endpoint/placement.py` | built; it was allowed to slip [A65] |
| 37 | Forks go to the parent's node | M | 10 | `group_endpoint/placement.py`, `group_endpoint/session_key.py` | built; it was allowed to slip [A65] |
| 38 | Speed weighting | S | 10, 22 | `group_endpoint/placement.py` | missing; **may slip** [A65], pending OP16 and OP42 |
| 39 | Usage per user shown in Admin | S | 10 | `accounts_usage.py` | counting exists (docs/dev/accounts.md); not covered by the audit; **may slip** [A65] |

**Already built, per the audit**

| What | Where |
|---|---|
| Only the primary serves the web page; another node redirects browsers | `web/src/primary_only.rs`; the other node still answers `/api/automations*` (item 24) |
| The primary keeps accounts and sign-in; another node forwards to it | `accounts_secondary.py:1` |
| Telegram, Matrix and Discord bridges run only on the primary | `ragon-rs/chat/src/cli.rs:349`, `ragon-rs/src/chat.rs:100`, `matrix_homeserver.py:97` |
| The primary manages nodes over SSH | `node_pairing.py:5`, `node_serve.py:103` |
| Remote control goes through the primary | `model_gate_control.py:105,309`, `model_gate_relay.py:124` |
| A single node uses loopback and serves its own page | `node.rs:228` |

**Not in this list:** the encryption of histories (OP34).
