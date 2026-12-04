# Phone messenger bridges run on the primary node only

**Status:** Proposed, spec only, nothing built. Target release **0.9.10**. Written 2026-11-28 to answer the owner's rule of 2026-11-28: *all phone messenger bridges (Signal, Telegram, Matrix, Discord, and the planned KakaoTalk and WeChat) always run on the fleet's primary node, never on a secondary.*

**Spec owner:** the owner. **Depends on:** [AUTH](./DREAMFERENCE_AUTH.md) §7 (one primary per network, secondaries pin it) and §14.1 (chat bindings live on the primary); [SINGLE_ENDPOINT](./DREAMFERENCE_SINGLE_ENDPOINT.md) §5 (the primary is the one door; remote access reaches only the primary), §6 (failure of the primary), §7.1 (a single node changes nothing); [RAGON_SIGNAL](./DREAMFERENCE_RAGON_SIGNAL.md), [RAGON_CHAT](./DREAMFERENCE_RAGON_CHAT.md), [RAGON_DISCORD](./DREAMFERENCE_RAGON_DISCORD.md), [RAGON_EGRESS](./DREAMFERENCE_RAGON_EGRESS.md); branch `spec/remote-sessions` (`DREAMFERENCE_RAGON_REMOTE_SESSIONS.md` §7.2: the primary places every session); branch `spec/kakao-wechat` (`DREAMFERENCE_RAGON_MESSENGERS_KAKAO_WECHAT.md`: two more `ragon chat` adapters, KakaoTalk's inbound path through the user's relay box).

---

## 0. Decisions, stated first

- **The rule.** A bridge (the `ragon-signal` daemon and its instances, the `ragon chat` bridge with every adapter, the Matrix homeserver and its proxy socket) starts only on a node whose role is *primary* or *single*. On a *secondary* every command that turns one on refuses with one sentence naming the primary (§2).
- **The role is the one AUTH already writes.** `~/.config/dreamference/node-advertise.json`, written by `ragon-admin node primary` (`dreamference/node/node_settings.py`: `set_self_primary`, `set_pinned_primary`):
  - `"primary": "<node id>"` pins another node → **secondary**;
  - `"auth": "primary"` → **primary**;
  - neither (no file, or no pin) → **single**, which behaves exactly as primary (§3).
  No new setting and no new file. A bridge never decides the role itself, and never "takes" the primary role.
- **Phone traffic enters through the primary and may run anywhere** (§4): the bridge on the primary starts the turn; the primary places the session (REMOTE_SESSIONS §7.2) and the model call (SINGLE_ENDPOINT §2-§4); approvals and replies come back through the primary's bridge.
- **No automatic move of bridges in 0.9.10.** When the primary is down the phone gets no answer, and every other surface says "primary unreachable" plainly (§5). Moving bridges to another node is later work (§5.4), tied to the manual `node promote` of SINGLE_ENDPOINT §6.
- **Upgrade stops a bridge found on a secondary** and says how to pair it on the primary (§6). No bridge state is copied between nodes in 0.9.10.
- **The egress audit treats a bridge on a secondary as a finding**, not a declared exception (§7.1); `server start` on a secondary stops one it finds (§7.2).

## 1. Terms

- **Primary:** the node that keeps the accounts (AUTH §7) and, from 0.9.10, is the group's one endpoint (SINGLE_ENDPOINT). One per network.
- **Secondary (member):** a node whose `node-advertise.json` pins another node's id as its primary.
- **Single:** a node that pins no primary. A lone install; also a primary that has not run `node primary --self` yet. Treated as primary everywhere in this spec.
- **Bridge:** anything that holds a connection to a phone messenger for the user: `ragon-signal.service` and `ragon-signal@<name>.service` (system units), `ragon-chat.service` (user unit, adapters Telegram, Discord, Matrix client, and later KakaoTalk, WeChat, WeCom), `ragon-matrix-proxy.socket` and the tuwunel homeserver container.
- **Bridge command:** a command that turns a bridge on or adds an account to it: `ragon signal setup [--name NAME]`, `ragon chat start|serve`, `ragon chat telegram|discord setup`, `ragon chat kakao|wechat|wecom setup` (when built), `ragon-admin matrix start`.

## 2. A bridge starts only on the primary (point 1)

### 2.1 The role reader

- **Rust:** one function, `node_role(home) -> NodeRole { Single, Primary, Secondary { primary_id } }`, in the std-only crate `ragon-rs/node-locator/` (so `ragon`, `ragon-chat`, `ragon-signal` and `ragon web` share it; the byte-identical copy in `ragon-web-rs/src/node_locator.rs` gets it too and the existing comparison test keeps them equal). It parses `node-advertise.json` by hand (the crate has no serde): only the two keys above. An unreadable or malformed file is **Single** with a warning on stderr, never a refusal: a broken file must not take a lone user's phone away.
- **Python:** `NodeSettings.role()` next to `auth_primary()` and `pinned_primary()`, same three answers.
- **The system account** (`ragon-signal`) cannot read the user's config (SIGNAL §10). It asks `ragon web`'s new `GET /api/node/role` (loopback, the same way it reads `/api/airgapped`), which answers `{"role": "single|primary|secondary", "primary_id": …, "primary_name": …}`.

### 2.2 The refusal

On a secondary every bridge command prints **one sentence on stderr and exits 2** (the code `ragon chat` already uses for a refused subcommand), changing nothing:

> Phone bridges run only on the primary node, `<primary name>`; run `<the same command>` there.

- `<primary name>` is the primary's advertised node name if a browse for its id answers within the usual 2 s, else its short id (`node-` + 8 hex). The browse never blocks longer; no host name or address is printed.
- `<the same command>` is the command as typed, so it can be copied.
- The commands affected: `ragon chat start`, `ragon chat serve` (what the unit runs, so a unit started by hand on a secondary exits at once with the same line in its journal), `ragon chat telegram setup`, `ragon chat discord setup`, `ragon chat kakao|wechat|wecom setup` (from the day they exist; the KAKAO_WECHAT rows add the check), `ragon signal setup [--name]`, and `ragon-admin matrix start`.
- `ragon pair <kind>` is **not** refused on a secondary: pairing already asks the primary's `POST /ragon/v1/bindings` (AUTH §14.1), so the code it prints works wherever it was asked.
- The `ragon-signal` daemon checks the role when it starts and every 60 s with the air-gap read. On a secondary it does not connect to Signal; it writes the sentence to its journal and its status file and waits (no exit, so a unit with `Restart=always` from an older setup does not loop). `ragon signal status` shows the sentence.
- Status, stop, off and remove commands (`ragon chat status|stop`, `ragon signal status|stop|remove`, `ragon-admin matrix stop|status|remove`) are **never** refused: the user must be able to clean up a secondary.

## 3. A single-node install (point 2)

A single node is the primary. The role reader answers **Single**, every check in this spec passes, and no command, unit, file, audit line or message changes. A test runs each bridge command's check with no `node-advertise.json` and with one that has `advertise` only, and asserts the same outcome as before the change (§8, T2). This is SINGLE_ENDPOINT §7.1's rule applied to the bridges.

## 4. A task from the phone enters on the primary and may run anywhere (point 3)

- **Entry.** The phone's message reaches the bridge on the primary. The bridge talks to the primary's own `ragon web` on loopback, as today; nothing about the bridge-to-`ragon web` path changes.
- **Placement.** `ragon web` starts or resumes the thread through the primary's placement call (REMOTE_SESSIONS §7.2: the node this account last attached to if up, else the primary if it has room, else the least-loaded secondary serving the model). A session placed on a secondary is attached through the primary's front door, so the bridge and `ragon web` see only the primary. Model calls go to the endpoint, which places them by load (SINGLE_ENDPOINT §2-§4).
- **The thread key stays on the primary.** `threads.json` and the hub's map from a messenger thread (`telegram:<chat>/<topic>`, a Signal conversation, a Discord DM, a Matrix room) to a Ragon thread id stay in the bridge's state on the primary. The placement's node id is kept beside the thread id so a follow-up goes back to the same node (placement rule step 1).
- **Approvals.** A command or file approval raised by a session on any node reaches every subscriber with the same request id (REMOTE_SESSIONS F11); the primary's `ragon web` is a subscriber, so the bridge shows the buttons as today. The user's answer goes back the same way. No secondary ever talks to a messenger.
- **Replies, Stop, steering, files back, voice.** Unchanged in shape: they pass through `ragon web` on the primary. Voice goes to `/api/transcribe` on the primary, which may proxy it to a node with the speech sidecar (SINGLE_ENDPOINT §1 table). Files back (`/api/ask/files`) are read from the thread's folder on the node that runs the session, through the front door.
- **Night Shift from the phone.** `/night add` queues on the primary; `--on <node>` (or the scheduler) hands the task to a secondary as today (NODE §18.8). Morning reports are pushed by the primary's bridge.
- **In 0.9.10 the bridge lists only threads the primary knows** (the 1.0 router of REMOTE_SESSIONS §7.3 merges lists). Because a phone thread is always started through the primary, every phone thread is in its map; no phone thread is lost to this limit.

## 5. When the primary is unreachable (point 4)

### 5.1 What "unreachable" means

The primary is unreachable from a node when its gate's `GET /ragon/v1/info` has not answered for 30 s (two checks 15 s apart, reusing AUTH §7's check). A secondary records the time it first failed in memory (no file), and its `ragon web` and CLI read it from the gate's `/ragon/v1/info` answer on loopback (`primary: {id, name, reachable, since}`).

### 5.2 What each surface shows

| Surface | What the user sees |
|---|---|
| The phone (any messenger) | Nothing new can be sent while the primary is down: the bridge is down with it. Signal shows the message delivered with no answer; Telegram, Discord and Matrix the same. **When the primary is back**, before answering, the bridge sends one line: "Ragon was unreachable from HH:MM to HH:MM UTC." and then answers the most recent message of each thread; older messages that waited are listed by their first words, not answered (§9 Q3). |
| The phone, primary up but its session node down | The bridge answers at once: "The node running this thread is unreachable; send again to continue on another node." The next message starts a new placement. |
| `ragon chat status`, `ragon signal status`, `ragon-admin matrix status` on a secondary | "Phone bridges run on the primary `<name>`; it is unreachable since HH:MM UTC." (exit 0, status commands never fail on it). Reachable: "Phone bridges run on the primary `<name>`." |
| `ragon-admin node list` / `node status` | The primary's row says `unreachable since HH:MM UTC`; the bridges column says `on primary` for every node. |
| `ragon web` on a secondary (the browser page) | A one-line banner: "Primary `<name>` unreachable since HH:MM UTC: sign-in, phone messages and new work wait for it." |
| Desktop app and TUI | The existing "authentication server unreachable" (AUTH §7) message, unchanged; the TUI's `/status` adds the primary's state line. |
| `ragon-admin egress-audit` on a secondary | One line `primary: unreachable` in the report header; not a finding by itself. |

### 5.3 Not done in 0.9.10

- No secondary sends anything to a messenger on the primary's behalf; it holds no bridge credentials.
- No notification to the phone at the moment the primary goes down (nothing that could send it is up).

### 5.4 Later work (listed, not designed)

- **Move bridges with `node promote`.** When the manual promotion of SINGLE_ENDPOINT §6 (1.0) makes another node the primary, the bridges' state (`bridge.json`, `threads.json`, the Telegram and Discord tokens, the Signal linked device's data, the Matrix homeserver volume) moves with it over the pairing, and the old primary's bridges are stopped. Signal's linked device cannot be cloned safely (two devices with one identity); promotion re-links it.
- **A standby bridge** that starts on the standby primary (SINGLE_ENDPOINT S5.7, version 1.1).
- **A "down" notice to the phone** from outside the fleet (the user's relay box could answer KakaoTalk's skill server with "unreachable", since Kakao requires an answer within 5 s anyway; KAKAO_WECHAT §4).

## 6. Migration: a bridge running on a secondary today (point 5)

### 6.1 When it is found

At the first of these on a secondary after the upgrade to 0.9.10:

1. `ragon update` (after the binaries are replaced; it already runs as the user);
2. `ragon-admin node provision <node>` from the primary (the full update, NODE "Updating a node"), which has root on the node through `sudo -S`;
3. `ragon-admin server start` (§7.2);
4. the bridge itself starting (§2.2): `ragon chat serve` exits; the Signal daemon idles.

### 6.2 What is done

- **`ragon-chat.service` (user unit):** `systemctl --user disable --now`. The bot tokens and `threads.json` stay on disk, untouched.
- **`ragon-matrix-proxy.socket` and the homeserver container:** stopped and disabled through `ragon-admin matrix stop`; the volume is kept.
- **`ragon-signal.service` and `ragon-signal@*.service` (system units):** stopping them needs root. Step 2 (`node provision`) disables them; `ragon update` cannot, so the daemon idles (§2.2) until provisioning or `ragon signal stop` runs, and the message says so. The linked device's data under `/var/lib/ragon-signal*` stays.
- Nothing is deleted. `ragon chat telegram off`, `ragon signal remove` and `ragon-admin matrix remove` remain the user's choice.

### 6.3 The message

Printed once per bridge by the command that stopped it, and written to `~/.local/share/dreamference/bridges-moved.txt` so `ragon chat status` and `ragon signal status` repeat it until the user runs the bridge on the primary:

> The Telegram bridge was stopped: phone bridges now run only on the primary node, `<name>`. On `<name>`, run `ragon chat telegram setup` with the same bot token, then `ragon chat start`. Your pairings are kept; threads start fresh.

Per messenger, the second sentence is:

| Bridge | How to pair it on the primary |
|---|---|
| Telegram | `ragon chat telegram setup` with the same bot token, then `ragon chat start`. Pairings are kept (they live on the primary, AUTH §14.1); topics start fresh. |
| Discord | `ragon chat discord setup` with the same bot token, then `ragon chat start`. Pairings kept. |
| Signal | `ragon signal setup` (add `--name NAME` for a named instance) and scan the new code; then remove the old "ragon" device under Signal → Settings → Linked devices. |
| Matrix | `ragon-admin matrix start`, then `ragon-admin matrix add-user` for each user; the old homeserver's rooms stay on the secondary until `ragon-admin matrix remove` there. |
| KakaoTalk, WeChat | Not shipped before 0.9.10; nothing to migrate. Their setup refuses on a secondary from the first build. |

A bot token is a single credential: running the same Telegram or Discord bot on two nodes at once makes each lose updates. The migration therefore stops the secondary's bridge **before** the message invites a setup on the primary, and `ragon chat telegram|discord setup` on the primary warns when the token's `getMe`/`/users/@me` answers but `getWebhookInfo` or the Gateway session shows another poller (best effort, one line, not a refusal).

## 7. Egress audit and `server start` (point 6)

### 7.1 The egress audit (`dreamference/audit/egress_audit.py`)

- **Primary and single: unchanged.** `declared_exceptions()` names each bridge that is on (Signal units, `ragon-chat.service` with Telegram or Discord, the Matrix proxy socket, later KakaoTalk's hooks name and WeChat's iLink/WeCom hosts), and the hosts a bridge may resolve (`DISCORD_HOSTS` and the like) are allowed only while that bridge is on.
- **Secondary: a bridge is a finding.** Any of `SIGNAL_UNIT`, a `ragon-signal@` instance, `CHAT_UNIT` or `MATRIX_PROXY_UNIT` enabled is reported as a **failure** with the line "Phone bridge `<unit>` is on, but this node is a secondary; phone bridges run only on the primary `<name>`." None of the bridge hosts is allowed on a secondary, so a resolve of `api.telegram.org`, Discord's four hosts, Signal's servers or the Kakao/WeChat hosts fails the audit too.
- The provisioning readiness table (NODE "Provisioning a node with a role", step 10) runs the audit, so a secondary with a bridge left on fails provisioning with that line.
- The audit reads the role with `NodeSettings.role()`; an unreachable primary is not a finding (§5.2).

### 7.2 `ragon-admin server start`

- **Primary and single: unchanged.** It never starts a bridge (bridges are their own units, started by their own commands) and prints nothing new.
- **Secondary:** after the model server is up, it checks the bridge units of §6.2. A user unit found on is stopped and disabled with the §6.3 message; a Signal system unit found on is reported with "run `ragon signal stop` (asks for your password) or provision from the primary", since `server start` does not take root. Exit status unchanged (a bridge is not a reason for the model server to fail).
- `ragon-admin server status` gains one line on every node: `bridges: on this node (primary)`, `bridges: none (single)`, or `bridges: on primary <name>`.

## 8. Tests, all mocked (point 7)

No test touches a real messenger, a real second node, root, systemd's real units or the network (repository rule: tests never write `/etc`, never run sudo, never browse; conftest stubs as for `NodeServiceFile` and `WifiPowerSave`). Each row below is one test unless it says otherwise.

| # | What | Where | How |
|---|---|---|---|
| T1 | The role reader: no file, `advertise` only, `auth=primary`, a pin, a malformed file, both keys set (pin wins) | `ragon-rs/node-locator` (Rust), `tests/test_node.py` | a scratch home; the Rust and Python answers compared on the same six files |
| T2 | Single node unchanged: every bridge command's check passes with no file and with `advertise` only | `ragon-rs/chat/src/cli.rs` tests, `ragon-rs/signal` tests, `tests/test_matrix_homeserver.py` | scratch home |
| T3 | Refusal on a secondary: each bridge command exits 2, prints exactly one line naming the primary and the command, and writes nothing (no unit file, no state dir, no token file) | same files; `ragon chat serve` in `ragon-rs/chat/tests/` | scratch home with a pin; a stubbed browse returning a name, and one returning nothing (short id printed) |
| T4 | Status, stop, off, remove are never refused on a secondary | as T3 | |
| T5 | `ragon pair` works on a secondary (asks the stand-in primary's `/ragon/v1/bindings`) | `ragon-rs/tests/auth_commands.rs` | the existing stand-in gate |
| T6 | Signal daemon on a secondary: does not start signal-cli, idles, status file holds the sentence; becomes primary at the next 60 s read and starts | `ragon-rs/signal/tests/` | the scripted signal-cli and the stand-in `ragon web` answering `/api/node/role` |
| T7 | `GET /api/node/role` answers the three roles and the primary's name and reachability | `ragon-rs/web` tests | scratch home, stubbed gate `/ragon/v1/info` |
| T8 | A phone turn placed on a secondary: the bridge's thread map keeps the node id; the follow-up goes to the same node; an approval from the secondary's session reaches the bridge with the same id; the answer returns | `ragon-rs/chat/tests/` | the stand-in Bot API, a stand-in `ragon web` whose placement answers a secondary id, a fake session event stream |
| T9 | Session node down: the bridge's one-line answer, and a new placement on the next message | as T8 | the stand-in placement answers "unreachable" |
| T10 | Back after the primary was down: one "unreachable from … to …" line, the newest message per thread answered, older ones listed | as T8, and Signal's tests | stand-ins replay a backlog with timestamps |
| T11 | Status surfaces on a secondary, reachable and unreachable (§5.2 table, the CLI rows and the `ragon web` banner) | the crates' CLI tests; `ragon-rs/web` tests; `tests/test_node.py` | stubbed `/ragon/v1/info` |
| T12 | Migration: `ragon update`'s post-step, `server start` and the provision step each stop exactly the user units on a secondary, report the Signal system unit, write `bridges-moved.txt`, print the per-messenger message; on a primary they do nothing | `ragon-rs/src/update.rs` tests, `tests/test_model_gate.py`, `tests/test_node_role_provisioner.py` | a fake `systemctl` on PATH recording calls; provision with its `--dry-run` path and a recorded sudo stub |
| T13 | Egress audit: on a secondary each bridge unit is a failure with the line of §7.1 and no bridge host is allowed; on a primary the declared exceptions are byte-identical to before | `tests/test_egress_audit.py` | the existing `_unit_enabled` stub and fake trace |
| T14 | KakaoTalk and WeChat setup refuse on a secondary | the KAKAO_WECHAT adapters' tests | added by those rows when the adapters land |

The dependants rule (AGENTS, 2026-11-09) applies: a change to `node-locator` runs the tests of every crate that builds against it (`rg -l "node-locator" ragon-rs/*/Cargo.toml`), and the release workflow's step `cargo test --release -p ragon-signal -p ragon-chat -p ragon-sync -p ragon-loop-guard` is run verbatim before a row is called done. The live messenger test (`scripts/messenger_live/`) is not changed; it runs on the primary, and on a secondary its preflight prints the §2.2 sentence and exits 3 ("needs the owner").

## 9. Open questions (each with the recommended default)

1. **Should `ragon chat start` on a secondary offer to run the command on the primary over the pairing (SSH, `node run`) instead of refusing?** Default: **no**, refuse with the sentence. A bridge setup asks for tokens and a QR scan in the user's terminal; forwarding that over the job sandbox is fragile, and the rule is clearer when the command says where to go.
2. **Should the upgrade copy a secondary's Telegram or Discord token to the primary, so the user does not paste it again?** Default: **no** in 0.9.10. A token is a secret; copying it between machines is the kind of move the owner has asked to decide case by case, and pasting it once is minutes of work. Copying comes with `node promote` (§5.4).
3. **When the primary comes back after an outage, should the bridge answer every message that waited, or only the newest per thread?** Default: **the newest per thread**, older ones listed by their first words. Answering a backlog of stale questions in order floods the phone and spends GPU time on questions the user has likely moved past.
4. **A secondary whose pinned primary has been gone for days (for example a box moved to another network): should it ever start bridges on its own?** Default: **no**. The user re-points it with `ragon-admin node primary --self` (making it a primary or a lone node), after which the bridge commands work. A node never changes its own role.
5. **Should the Matrix homeserver's rooms be moved from a secondary to the primary at upgrade?** Default: **no**. The homeserver's volume stays on the secondary, the primary starts a fresh one, users re-join. Very few installs run Matrix on a secondary, and a volume move is the same work as the later `node promote` move (§5.4); it is done once there.
6. **Should `server start` on a secondary refuse to start the model server while a bridge is on?** Default: **no**. It stops the user-unit bridges and reports the Signal unit, then starts as usual: the model server is what the group needs from that node, and refusing it punishes the fleet for a phone setting.
7. **Does "primary unreachable" on the phone need a notice from outside the fleet in 0.9.10?** Default: **no**; listed as later work (§5.4). Only KakaoTalk's skill server path (through the user's relay box) could answer without the primary, and KakaoTalk ships after 0.9.10.

## 10. Implementation rows for 0.9.10

Sizes in agent-days. Model tier: **local** = the local model through the ragon `task` tool first (bridge work, per the brief), with the cheapest hosted model reviewing the diff and taking over only if the local model's diff is refused twice; **cheapest** = the cheapest hosted model that passes the row's tests.

| Row | Unit | Size | Tier | Depends on |
|---|---|---|---|---|
| B1 | Role reader: `node_role()` in `node-locator` (both byte-identical copies) and `NodeSettings.role()`; T1 | 0.5 | local | — |
| B2 | `ragon web` `GET /api/node/role` (role, primary id and name, reachable, since); T7 | 0.5 | local | B1, SINGLE_ENDPOINT's `info` `primary` object |
| B3 | `ragon chat` refusals: `start`, `serve`, `telegram|discord setup`; status/stop untouched; T2-T4 for chat | 0.5 | local | B1 |
| B4 | `ragon signal setup` refusal and the daemon's idle-on-secondary with the 60 s re-read; T2-T4, T6 for Signal | 1.0 | local | B1, B2 |
| B5 | `ragon-admin matrix start` refusal; T2-T4 for Matrix | 0.25 | local | B1 |
| B6 | Phone turn placement: thread map keeps the node id, follow-ups sticky, approvals and replies through the primary, "session node unreachable" answer; T8, T9 | 1.5 | local, then cheapest | B3, REMOTE_SESSIONS §7.2 (place call and ticket) |
| B7 | Back-after-outage line and newest-per-thread answering in both crates; T10 | 1.0 | local | B3, B4 |
| B8 | Unreachable states: status lines in the three CLIs, `node list`, `server status`, the `ragon web` banner, TUI `/status` line; T11 | 1.0 | cheapest | B1, B2 |
| B9 | Migration: `ragon update` post-step, provision step (Signal units disabled with root), `bridges-moved.txt` and the per-messenger messages, the bot-token double-poller warning; T12 | 1.0 | local | B1, B3, B4, B5 |
| B10 | `server start` on a secondary stops user-unit bridges, reports Signal; `server status` line; T12's `server start` part | 0.5 | cheapest | B1, B9 (shared stop helper) |
| B11 | Egress audit: bridge on a secondary is a failure, no bridge host allowed there; primary byte-identical; T13 | 0.5 | cheapest | B1 |
| B12 | KakaoTalk/WeChat/WeCom setup check (one call to B1's reader in each adapter's setup); T14 | 0.25 | local | B1, the KAKAO_WECHAT adapter rows |
| B13 | Docs: `docs/dev/messengers.md`, `docs/dev/node.md`, the user page `docs/messengers.md`, cross-references in SIGNAL, CHAT, DISCORD, KAKAO_WECHAT | 0.5 | cheapest | B3-B11 |
| B14 | Release check: the workflow's exact `cargo test --release -p ragon-signal -p ragon-chat -p ragon-sync -p ragon-loop-guard`, the dependants of `node-locator`, the Python suite | 0.25 | cheapest | all |
| | **Total** | **9.25** | | |

**Critical path:** B1 → B4 → B9 → B10 → B14 (3.25 days); B6 waits on REMOTE_SESSIONS §7.2, which is a 0.9.10 week-1 row there. Rows B1, B3, B5, B11 can start on the first day in parallel with nothing else built. If B6's dependency slips, phone turns stay on the primary for 0.9.10 (today's behaviour, still correct under the rule) and B6 moves to 1.0 without blocking the rest.
