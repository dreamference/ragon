# Ragon Chat: talking to Ragon from a phone messenger

**Status:** Phase 1 implemented and merged into `main`, off by default (§14 what was built, §15 the merge: `ragon chat …`, `ragon-admin matrix …`, stop disables the units). Phase 2 (images and attachments, fresh thread after silence, bounds and phone prompt, quick follow-ups, Telegram Phase 1 topics/rich/approvals, voice messages, files back, Night Shift from the phone, speed fixes) built in §16 (`ragon-rs/chat/src/`). Telegram went live on a real bot and is tested automatically against a real test bot via TDLib in `scripts/messenger_live/run.sh`; Matrix, Element X and Tailscale remain tested against stand-ins only. Proposed.

**Spec owner:** the user. **Depends on:** RAGON_ASK (Ask threads, `ragon web`, the bridge policy), RAGON_NODE (advertised nodes), RAGON_AIRGAPPED, DOCKER §6 (sidecars).

---

## 0. Decisions, stated first

- **Two messengers, two levels of privacy (the user):**
  - **Matrix, private.** A Matrix homeserver runs on the node, and the phone reaches it over a Tailscale VPN. Messages and answers never leave the user's machines.
  - **Telegram, less private.** It is for users who accept that their messages and answers pass through Telegram's servers, where bot chats are not end-to-end encrypted. It is off until the user turns it on, and turning it on says exactly that and asks for a yes.
- **One bridge, two adapters.** `ragon chat` is one process with a Matrix adapter and a Telegram adapter. Everything that is not messenger-specific is shared and tested once: threads, approvals, commands, rendering, splitting and access control.
- ~~**A chat is an Ask thread** (RAGON_ASK §3): no repository, a scratch folder (`ask/chat-<hex>` since §16.3), the `chat` prompt (`ragon-rs/prompts/chat.md`, falling back to `ask`; §16.3), and the same sandbox as an Ask thread in the browser. Threads started from a phone appear in the web UI and the desktop app, because they live in the same `ragon app-server`.~~ (2026-12-30, replaced by 0.1 / Views)
- **The bridge is a client of `ragon web`, never of the app-server directly.** Every message it sends passes the same bridge policy as a browser tab: allow-lists, dropped fields, named prompts and Ask folders. The policy stays in one place.
- **The bridge is a separate process, not part of `ragon web`.** `ragon web` promises it "calls nothing on any network". The Telegram adapter must reach `api.telegram.org`, so it lives elsewhere, and a crash in a messenger adapter cannot take the web UI down.
- **No open port for Telegram.** The adapter long-polls `getUpdates`, so no webhook and nothing reachable from the internet.
- **The private homeserver cannot reach the internet at all.** It runs on an internal Docker network (§5.2). This is enforced, not configured: no federation, no URL previews, no push gateway, because no route exists.

### 0.1 Messengers are views of one thing

> Make the default session the same for all messengers starting from 0.9.13 same with threads they should be shared. Messengers are just different views of the same thing. make this a law.

Each paired messenger opens Coordinator (the home session) and can continue the account’s other threads. See [Views](#views).


## 1. What the user gets

From the phone, in Element X (Matrix) or Telegram, a private chat with **Ragon**:

- **Questions and answers in a conversation.** Ask a question and get the answer as it is written. Telegram streams it live; Matrix shows "Ragon is typing…" and then the answer. The agent can search the web (at `/airgapped off`), read the user's files (`docs_*`), mail, Drive and Calendar (`/apps`), exactly as an Ask thread can.
- **Commands,** the same in both messengers:

| Command | What it does |
|---|---|
| `/new` | ~~The next message starts a new Ask thread. Without it, messages continue the current one.~~ (2026-12-30, replaced by 0.1 / Views) |
| `/stop` | Interrupts the running turn (`turn/interrupt`). Telegram's stop button on a streaming answer does the same. |
| `/threads` | ~~The last 10 threads started from this chat, numbered, with their names.~~ (2026-12-30, replaced by 0.1 / Views) |
| `/use <n>` | Continues thread `n` from that list. |
| `/status` | Model server, air-gap level, the current thread, and whether a turn is running. |
| `/night add <task>` \| `/night status` | Queues a task for Night Shift tonight (with the thread's last exchange, confirmed before queueing) or shows the queue (§16.8). |
| ~~`/cavemode [level]`~~ | **Removed**. Set how terse the thread's answers were. |
| `/help` | This table. |
| `/pair <code>` | Telegram only: pairs this Telegram account (§4.1). |
| `/app` | Telegram only: opens `ragon web` as a Telegram Mini App when `[chat] telegram_mini_app_url` is set ([TELEGRAM_MOONSHOT §15](./DREAMFERENCE_RAGON_TELEGRAM_MOONSHOT.md)). |

- ~~**Approvals on the phone.** When the agent or the bridge asks for something (since phone threads run with `approval_policy = "never"`, §16.3, so command escalations are refused and rerun sandboxed without asking; approvals are used for `/night add`, sending files back, and Mini App launch pairing), the chat shows the request with **Approve** and **Decline**: buttons in Telegram, ✅/❌ reactions or replying `yes`/`no` in Matrix. Nothing is approved by silence: after 10 minutes the bridge declines and says so.~~ (2026-12-30, replaced by 0.1 / Views)
- ~~**A message during a running turn** steers it (`turn/steer` with `expectedTurnId` set to the running turn), as typing into a running session does. If the server refuses the steer, for example because the turn just ended, the message starts the next turn instead.~~ (2026-12-30, replaced by 0.1 / Views)

**Not in Phase 1** (§13): photos, files and voice messages, and queuing Night Shift tasks (all built in Phase 2, §16.1, §16.6–§16.8); Work threads on a repository (built for the Mini App and `ragon web` in [CHAT_REPOS](./DREAMFERENCE_RAGON_CHAT_REPOS.md)); group chats; end-to-end encryption inside Matrix (§5.4 says why it is not needed for privacy).

## 2. Architecture

```
 Element X ── Tailscale (WireGuard) ── tailscale serve (HTTPS, tailnet name)
                                              │
                                              ▼
                         tuwunel homeserver  (container, internal network: no route out)
                                              ▲  Client-Server API, as the bot account
                                              │
 Telegram app ── Telegram servers ◄── HTTPS long poll ── ragon chat serve ──► ragon web (127.0.0.1:3100, /ws)
                                                          (user unit)            │  bridge policy, Ask folders
                                                                                 ▼
                                                                          ragon app-server ─► model server
```

- **`ragon chat serve`** runs as the user unit `ragon-chat.service` (`ragon chat start` and `stop`, as `ragon web` does). It holds one bridge connection to `ragon web` and runs each enabled adapter as a task. One adapter failing, for example Telegram unreachable, logs, backs off (exponential, capped at 5 minutes) and never stops the other.
- **Reaching `ragon web`.** The bridge signs in the way `ragon web ask` does: it writes a one-time login code into `ragon web`'s state folder and trades it for a session cookie (RAGON_ASK §16, `ask_client.rs`). The bridge runs as the user, outside any sandbox, so it can write that folder; a sandboxed command cannot. If `ragon web` is not running, the bridge starts it (`ragon web start`) and waits up to two minutes.
- **One bridge connection for every chat.** The connection carries every thread's notifications. ~~The bridge routes them by `threadId` to the chat that owns the thread.~~ (2026-12-30, replaced by 0.1 / Views) Route each turn’s answer to its originating view.
- **Reconnecting means signing in again.** Sessions made from one-time codes live in `ragon web`'s memory (RAGON_ASK §16), so a restarted `ragon web` no longer knows the bridge's cookie. On a closed socket, or a refused upgrade, the bridge:
  1. writes a fresh login code and signs in again;
  2. reopens the bridge and resubscribes (`thread/resume`) to every thread with a turn in flight;
  3. reads back with `thread/turns/list` any turn that ended while it was away, so its answer is still delivered.
- **Night Shift gives way** to a chat turn as it does to a browser tab, because `ragon web` keeps the busy marker per connection (RAGON_DESKTOP §8.3).

## 3. The conversation model (shared by both adapters)

- ~~**State.** `~/.ragon/chat/threads.json` maps each chat (`telegram:<chat id>` or `matrix:<room id>`) to its current thread and its last 10 threads. It is replaced whole, written via a temporary file and a rename.~~ (2026-12-30, replaced by 0.1 / Views)
- ~~**A new thread** is `thread/start` with `{"prompt": "ask"}`. The policy makes it an Ask thread with its own scratch folder. The bridge names it from the first message's first 60 characters (`thread/name/set`).~~ (2026-12-30, replaced by 0.1 / Views)
- **A turn** is `turn/start` with the message text. The answer is the concatenation of `item/agentMessage/delta` for the thread, until `turn/completed`. An `error` notification without `willRetry` ends the turn and is reported to the chat in one line.
- **Rendering.** The model writes Markdown. A small renderer turns it into each messenger's format:
  - **What it renders:** bold, italic, inline code, code blocks, links, and headings rendered as bold. Everything else is escaped.
  - **Telegram:** its HTML subset.
  - **Matrix:** `formatted_body` (`org.matrix.custom.html`), with the plain text as `body`.
  - **If the format is refused** (Telegram's "can't parse entities"), the bridge resends as plain text. A failed render never loses an answer.
- **Splitting.** Telegram allows 4,096 characters per message, and the bridge splits Matrix messages at 16,000. Splits fall on a paragraph, then a line, then a word. A code block is closed at the split and reopened in the next part.
- **Approvals.**
  - **What is relayed:** a server request on the chat's thread becomes a chat message showing what is asked (the command, the reason, the files), cut to 1,000 characters.
  - **How it is answered:** the answer is the JSON-RPC response to that request, sent back through `ragon web`. `ragon web` accepts an answer only to a request it has seen and not yet answered (the policy's pending set).
  - ~~**Who can answer:** only the paired user, in that chat.~~ (2026-12-30, replaced by 0.1 / Views)
  - ~~**No choice in 10 minutes:** the bridge sends the decline payload and says so in the chat.~~ (2026-12-30, replaced by 0.1 / Views)
  - **The payloads,** from the pinned protocol (`app-server-protocol/src/protocol/v2/item.rs` and `permissions.rs`):

| Request | Shown | Approve sends | Decline sends |
|---|---|---|---|
| `item/commandExecution/requestApproval` | `command`, `reason`, `cwd` | `{"decision": "accept"}` | `{"decision": "decline"}` |
| `item/fileChange/requestApproval` | `reason`, `grantRoot` | `{"decision": "accept"}` | `{"decision": "decline"}` |
| `item/permissions/requestApproval` | `reason`, `permissions` (network, file system) | `{"permissions": <the requested profile>, "scope": "turn"}` | `{"permissions": {}, "scope": "turn"}` |
| `item/tool/requestUserInput` | each question's `header`, `question` and `options` | `{"answers": {"<question id>": {"answers": ["<chosen label or typed text>"]}}}` | the same with empty `answers` |

  - ~~**Approve means once.** "For this session" (`acceptForSession`) and policy amendments are not offered from a phone. A question marked `isSecret` is refused with a line telling the user to answer it at a computer, because a secret typed into a messenger stays in its history.~~ (2026-12-30, replaced by 0.1 / Views)
- **Air gap.** The bridge reads the user-level air-gap level (`ragon-airgapped`, the user's config file, not a repository's) every minute and at every message:
  - **At `on`,** the Telegram adapter stops relaying: incoming messages are answered with one line saying why, and nothing is sent to the agent. Matrix keeps working, because the whole path stays on the machine.
  - **Turned on while an answer is written,** nothing more of that answer goes to a messenger off the machine: no draft, final text, file or request. The chat gets one line saying so, and the answer stays in its thread. It stays withheld when the air gap goes off again before it ends. What the messenger already has cannot be taken back.
  - **One thread at `on`** (SIGNAL §11): Telegram and Discord do not use a thread whose own level, its folder's or the user's is `on`, asked through `GET /api/airgapped?thread=<id>` before `/use N` switches to it and before every message or attachment goes to the current thread. `/use` answers "Not switched: …"; a message is not sent. For Coordinator, say so in one line and wait on it. Any other thread is left, and the next message starts a new one. No answer naming the thread refuses too, keeping the thread. Matrix is not asked, as at the user's `on`. During a turn the thread's level is asked every two seconds and once more at its end; at `on` the rest of the answer is withheld as above, and without an answer naming the thread the end is not sent.
  - **What the agent sees:** Ask threads follow the air gap as usual, so at `on` the agent has no web search, whichever messenger asked.

## 4. Telegram

### 4.1 Turning it on, and pairing

1. **`ragon chat telegram setup`.**
   - **The warning.** It explains, in four lines, that everything sent to the bot and every answer passes through Telegram's servers unencrypted, that this may include mail, files and code the agent reads, and that Telegram keeps the chat history. The user must type `yes`.
   - **The token.** It asks for the bot token from @BotFather, read from the terminal with echo off and never taken as an argument, where it would be visible in the process list. It checks the token with `getMe`, stores it, and prints the bot's `@username`.
   - **Without a terminal,** setup refuses: consent must be typed by a person.
2. **`ragon chat telegram pair`** prints an 8-digit code, valid for 10 minutes and for one use. The user sends `/pair <code>` to the bot from Telegram, and the bridge records that Telegram **user id** (a number that never changes, unlike a username).
   - **Codes are stored only as SHA-256 hashes,** as `ragon web` stores them.
   - **Ten wrong codes** withdraw every pending code.
3. **`ragon chat telegram users`** lists the paired users. **`ragon chat telegram remove <id>`** ends one. **`ragon chat telegram off`** deletes the token and the pairings.

### 4.2 What the bot accepts

- **Private chats with a paired user only.**
  - **Unpaired senders:** a message from anyone else gets one reply ("This is a private Ragon. Ask its owner to pair you.") at most once a day per sender, and is otherwise ignored.
  - **Groups and channels:** the bot leaves them at once (`leaveChat`).
- **Update types requested:** `message`, `callback_query` and `stopped_message_generation` (`allowed_updates`). Edited messages, inline queries and everything else are ignored.

### 4.3 Streaming

- **Live drafts.** While a turn runs, the bridge calls `sendMessageDraft` with the answer so far, at most once a second and at least every 20 seconds, since a draft lives 30 seconds. The draft carries `can_stop: true`, so Telegram shows a stop button. Pressing it arrives as `stopped_message_generation` and becomes `turn/interrupt`.
- **Before the first text,** an empty draft shows Telegram's own "Thinking…" placeholder.
- **The final answer** is `sendMessage`, which replaces the draft.
- **Drafts cut at 4,096 characters:** the draft shows the last 4,096 characters, and the final message is split (§3).
- **If `sendMessageDraft` is unavailable** (a Bot API error naming the method), the bridge falls back to `sendChatAction typing` every 4 seconds and the final message.
- **Commands** are registered with `setMyCommands` at start, so Telegram offers them on `/`.

### 4.4 Network

- **Destinations:** `https://api.telegram.org` only, with `getUpdates` long-polling (`timeout` 50 s). No webhook and no listening port.
- **Rate limits:** a `retry_after` answer is honoured.
- **Telegram unreachable:** the adapter backs off and retries. Matrix is unaffected.

## 5. Matrix

### 5.1 The homeserver

**tuwunel** (the maintained successor to conduwuit, Apache-2.0, `ghcr.io/matrix-construct/tuwunel`, arm64 and x86-64 images, release 1.9.3):
- **Why tuwunel:** one Rust process with an embedded RocksDB, no PostgreSQL, a small memory footprint, and simplified sliding sync (`/sync` v5), which Element X needs.
- **Why not the others:** Synapse would need PostgreSQL and much more memory, and Dendrite is archived.

`ragon-admin matrix start` (Python, beside the other sidecars, DOCKER §6):
- **The container:** `dreamference-matrix`, image pinned by digest, memory capped at `--memory=1g` (swap equal), data in the volume `dreamference-matrix-data`.
- **Its configuration** (environment):
  - `TUWUNEL_SERVER_NAME`: the server name (§5.3);
  - `TUWUNEL_ALLOW_FEDERATION=false`;
  - `TUWUNEL_ALLOW_REGISTRATION=true` with a random `TUWUNEL_REGISTRATION_TOKEN` (32 bytes). The token is needed to create any account, and the bridge uses it to create its own account and the user's;
  - `TUWUNEL_TRUSTED_SERVERS=[]`;
  - `TUWUNEL_URL_PREVIEW_DOMAIN_EXPLICIT_ALLOWLIST=[]`.
- **Its accounts:** creates the bot account `@ragon:<server name>` and stores its access token for the bridge.
- **`ragon-admin matrix add-user <name>`** creates a user account with a generated password, printed once on the terminal and never stored, and adds the user to the bridge's allow-list.
- **`ragon-admin matrix status`** reports the container, the address, the Tailscale state, the accounts and the allow-list. **`ragon-admin matrix stop`** stops the container and keeps the volume.

### 5.2 No route out

- **An internal Docker network.** The container runs on `dreamference-matrix`, created `--internal` with a fixed subnet (`172.31.231.0/24`), and the container has a fixed address (`.10`).
- **No way out:**
  - an internal network has no route to anything but the host;
  - with federation off there is nothing to contact anyway.
- **The host reaches it through a loopback proxy.** Docker publishes no ports for a container on an internal network, and `tailscale serve` may refuse a backend that is not on loopback. So `ragon-admin matrix start` also installs two user units:
  - `ragon-matrix-proxy.socket`, listening on `127.0.0.1:6167`;
  - `ragon-matrix-proxy.service`, running systemd's own `systemd-socket-proxyd 172.31.231.10:6167`.

  Nothing is added to install: the proxy ships with systemd. The bridge and `tailscale serve` both use `http://127.0.0.1:6167`. The host can reach the container's address across the internal network's bridge, the direction SWE-bench already relies on.
- **The consequence: no push notifications.**
  - **Element X's push gateway is unreachable.** The homeserver cannot reach it (sygnal at matrix.org, then Google or Apple), so the phone is notified only while Element X keeps its own connection.
  - **Android:** that works in the background.
  - **iOS:** it works only while the app is open, or briefly after.
  - **The opt-in:** `ragon-admin matrix push on` moves the container to the sidecar network, so pushes go out. A push carries the event id only (Element X's `event_id_only` format), so no message content leaves the machine, but metadata does: that a message arrived, and when. It is off by default.

### 5.3 Reaching it from the phone

- **With Tailscale (the decided route).**
  - **The setup check:** `ragon-admin matrix start` finds Tailscale running and signed in (`tailscale status --json`). It takes the node's tailnet name (`Self.DNSName` without its trailing dot, for example `gx10-1a2b.tail1234.ts.net`) as the **server name**, and runs `tailscale serve --bg --https=443 http://127.0.0.1:6167`.
  - **The server name is permanent.** Every account's id ends in it (`@owner:gx10-1a2b.tail1234.ts.net`), and Matrix has no way to rename a server. It is chosen once, stored in `matrix.json`, and passed to the container on every start. Renaming the machine, or moving it to another tailnet, changes its tailnet name: from then on `start` refuses, naming both names. The user either renames the machine back, or removes the homeserver (`ragon-admin matrix remove`, which deletes the volume) and starts again with new accounts.
  - **Signing in:** the phone, with Tailscale installed and signed in to the same tailnet, signs in to `https://<tailnet name>` in Element X.
  - **The certificate:** a real one, issued by Let's Encrypt through Tailscale. This needs HTTPS turned on once in the tailnet's admin console, and the command says so when it is off.
  - **The privacy cost:** the tailnet name appears in public Certificate Transparency logs. The name is public; nothing about messages is.
- **Without Tailscale: not in Phase 1.** `start` refuses and prints how to install Tailscale. A LAN-only mode (the `.local` name over plain HTTP) waits for Phase 0 to show whether Element X accepts a homeserver without HTTPS at all.
- **Installing Tailscale is left to the user.** `ragon-admin matrix start` does not install it: it needs root, and signing in to a tailnet is an interactive step with the user's account. The command prints the two install lines and stops. Headscale (self-hosted coordination) works the same way and is named as the fully self-hosted alternative.

### 5.4 Rooms and encryption

- **The bridge opens the room.** When the allow-list gains a user, the bridge creates a direct room (`createRoom`, `is_direct: true`, `preset: private_chat`, **no `m.room.encryption`**) and invites them. The user accepts the invite from "Ragon" in Element X.
- **Invites the bridge accepts:** only from allow-listed users, and only to rooms with two members.
- **Rooms the bridge leaves at once:**
  - an encrypted room (one with `m.room.encryption`), after one plain message explaining it;
  - a room that gains a third member.
- **Why no end-to-end encryption.**
  - **Everything is on the node:** the homeserver, the bridge and the agent are all on the node, and the phone's traffic is inside WireGuard and TLS.
  - **E2EE would protect only against the node itself,** which is also where the agent reads every message in plain text to answer it.
  - **The cost would be real:** a crypto store, device verification, and key backup for a bot.
  - **Revisit if** the homeserver ever runs somewhere other than the node.
- **Sync.**
  - **Request:** the bridge long-polls `/sync` (v3, `timeout` 30 s), keeping `next_batch` in its state file. The filter asks only for the event types it handles: `m.room.message` and `m.reaction` in the timeline, `m.room.member` and `m.room.encryption` in the state.
  - **A batch over 64 MiB** is not read. The bridge asks again from the same `next_batch` without the member state, then with one event a room, and reads each room's other missed events (up to 50 in all) from `/messages`, page by page and with at most 50 requests a room. If one event a room is still too much, it takes `next_batch` and the invites from a sync without events, and then syncs each joined room by itself; invites that are too large by themselves are skipped, and the log says so. Who can read such a room is asked of the homeserver first, as always.
  - **What it ignores:** events older than its start and its own events.
  - **Typing:** "Ragon is typing…" is `PUT /typing` (30 s, renewed) while a turn runs.

## 6. Credentials and their threat model

`~/.ragon/chat/` is a folder (mode 0700) holding:

| File | Contents |
|---|---|
| `telegram.json` | the bot token, the consent date, and the paired user ids |
| `matrix.json` | the homeserver URL, the server name, the bot's user id and access token, and the allow-list (written by `ragon-admin matrix`) |
| `matrix-admin.json` | the server name chosen once, the registration token, and whether push is on (`ragon-admin matrix` only) |
| `matrix-state.json` | the bridge's `next_batch` and the room it opened for each user |
| `threads.json` | ~~the chat → thread map~~ (2026-12-30, replaced by 0.1 / Views) |
| `pairing/` | pending code hashes |

The registration token in `matrix-admin.json` lets anyone who can reach the homeserver create an account. Only the node and the tailnet can reach it, and an account is useless to them: the bridge answers allow-listed users only.

**Stated plainly, as for the Google tokens (GOA §0): these files are readable by any command the agent runs.** Codex's sandbox limits writes, not reads. What that means:

- **A stolen Telegram token** lets someone read messages sent to the bot before the bridge does, and send messages as the bot. It does **not** let them command the agent: the bridge acts only on updates Telegram delivers from a paired user id, and Telegram cannot be made to deliver forged ones. `ragon chat telegram setup` again, after `/revoke` in @BotFather, rotates the token.
- **A stolen Matrix bot token** is usable only from inside the tailnet or the node, since the homeserver is not on the internet.
- **Pairing cannot be done from a sandbox.** Pairing needs a code that only `ragon chat telegram pair`, run by the user, creates. A sandboxed command cannot write the `pairing/` folder (the sandbox's writable roots exclude it), and codes are stored as hashes.

## 7. CLI

```
ragon chat start | stop | status | serve          the bridge (user unit ragon-chat.service)
ragon chat telegram setup | pair | users | remove <id> | off
ragon chat repos full-access on | off             phone repository worktrees (CHAT_REPOS §7)
ragon-admin matrix start | stop | status | add-user <name> | push on|off | remove
```

- **`ragon chat status`** reports:
  - each adapter: on or off, connected or not, and since when;
  - the paired users;
  - the threads with a running turn.
- **`ragon chat start`** refuses when no adapter is configured, and says which command configures one.
- **The homeserver commands are `ragon-admin`'s,** because containers are (DOCKER §6). The bridge reads `matrix.json`, which they write. They are `ragon-admin matrix …`.

## 8. Egress

- **`ragon chat`'s destinations, and nothing else:**
  - `127.0.0.1:<ragon web>`;
  - the homeserver, through the loopback proxy at `127.0.0.1:6167`;
  - `api.telegram.org:443`, only when Telegram is on.
- **The homeserver container:** none (§5.2), unless `push on`.
- **The agent's own egress is unchanged,** because a chat turn is an Ask turn. `ragon-admin audit egress` covers sessions, not the bridge. The bridge's destinations are listed here and checked by its tests, which run against stand-in servers only.

## 9. Night Shift, nodes and clients

- **Night Shift:** a chat turn counts as a person at a terminal (§2).
- **Where it runs:** on a node. On a client (a laptop), `ragon chat` works against that client's own `ragon web`, but the homeserver belongs on the node, which is always on. `ragon-admin matrix start` refuses on a machine without a node id.

## 10. Configuration

`[chat]` in the user's config file (`~/.config/dreamference/config.toml`), never the repository's:

| Key | Default | Meaning |
|---|---|---|
| `approval_timeout_s` | 600 | when an unanswered approval is declined |
| `telegram_draft_interval_ms` | 1000 | minimum gap between draft updates |
| `max_threads_listed` | 10 | `/threads` |
| `answer_seconds` | 180 | ~~an answer's time, then "answer now" (§16.3)~~ (2026-12-30, replaced by 0.1 / Views) |
| `tool_calls` | 25 | ~~an answer's tool calls, the same~~ (2026-12-30, replaced by 0.1 / Views) |
| `command_seconds` | 60 | ~~one command's time, the same~~ (2026-12-30, replaced by 0.1 / Views) |
| `telegram_topics` | true | topics as threads when the bot has them (MOONSHOT §14) |
| `telegram_rich` | false | rich messages built from blocks, until Phase 0 (MOONSHOT §14) |
| `night_repos` | [] | repositories `/night add` may queue in, besides every one already queued in (§16.8). **Being retired:** `/night add` now queues in the chat's current forge repository (specs/DREAMFERENCE_RAGON_CHAT_REPOS.md §11.2) |
| `night_report_to` | ["signal", "matrix"] | ~~which messengers get Night Shift's morning report; Telegram only when named (§16.8)~~ (2026-12-30, replaced by 0.1 / Views) |
| `sync_notices_to` | ["signal", "matrix"] | which messengers pass on sync's notices ([RAGON_SYNC §18.3](./DREAMFERENCE_RAGON_SYNC.md)); Telegram only when named (`chat_settings.rs`). Retiring it under [Views](#views) is proposed; the owner's answer is awaited, 2026-12-30 |
| `telegram_mini_app_url` | *(unset)* | plain `https://` URL of `ragon web` on the user's network, offered as Telegram's Mini App menu button and `/app` ([TELEGRAM_MOONSHOT §15](./DREAMFERENCE_RAGON_TELEGRAM_MOONSHOT.md), `telegram_app.rs`) |
| `new_thread_after_hours` | 0 | ~~a message after this long a silence starts a new thread; 0: never (§16.2; Signal reads it too, through `ragon web`)~~ (2026-12-30, replaced by 0.1 / Views) |
| `home_after_hours` | 4 | Hours of silence on this messenger before it returns to Coordinator. Set to 0 for never. |

## 11. Phase 0, measured before relying on it

1. **Element X:**
   - signing in to tuwunel through `tailscale serve`;
   - joining the bridge's unencrypted DM, and what it shows;
   - with plain HTTP on the LAN, whether it connects at all.
2. **The loopback proxy:** `systemd-socket-proxyd` reaching the container on the internal network from the host, and `tailscale serve` in front of it. If the host cannot reach an internal network's containers on some Docker version, the fallback is an ordinary sidecar network with the homeserver's outbound traffic blocked by tuwunel's own settings, a weaker guarantee that §0 would then have to state.
3. **Telegram on a real phone:**
   - `sendMessageDraft` streaming, the stop button, and `stopped_message_generation`;
   - a 10,000-character answer with code blocks, split.
4. **tuwunel:**
   - memory at rest and while syncing;
   - registration with the token through the client-server API;
   - that `/sync` v3 long-poll works for a bot.

## 12. Tests

All tests use stand-ins. None reaches Telegram, a homeserver, `ragon web` or Docker.

- **Bridge core:**
  - routing notifications to the right chat;
  - `/new`, `/use` and `/threads`;
  - steering during a turn;
  - approvals: answered, declined, timed out, and an answer to a request that was never asked, which is refused;
  - air gap `on` stopping Telegram and not Matrix;
  - the renderer and the splitter (code blocks across splits, plain-text fallback);
  - reconnecting to `ragon web` mid-turn and still delivering the answer.
- **Telegram adapter,** against a stand-in Bot API (an axum server):
  - pairing: one use, expiry, ten wrong codes;
  - an unpaired sender gets one reply a day;
  - a group is left;
  - drafts throttled, with the final message replacing them;
  - the stop button interrupts;
  - fallback without `sendMessageDraft`;
  - `retry_after` honoured;
  - the token never appears in logs or arguments.
- **Matrix adapter,** against a stand-in homeserver:
  - an invite from someone not on the allow-list is ignored;
  - an encrypted room is left;
  - a third member makes the bridge leave;
  - reactions and `yes`/`no` answer approvals;
  - typing is renewed;
  - `next_batch` persists across restarts.
- **`ragon-admin matrix`,** with Docker and Tailscale mocked:
  - the internal network and fixed address, and the proxy units;
  - the server name stored once, and `start` refusing when Tailscale's name has changed;
  - federation off and the registration token set;
  - the `tailscale serve` command line;
  - refusing on a machine without a node id;
  - `push on` moves the network;
  - `add-user` prints the password once and stores none.

## 13. Phases

- **Phase 1 (this branch):**
  - the bridge, both adapters, and `ragon chat` with its user unit;
  - `ragon-admin matrix`;
  - the tests above.
- **Phase 2 (built in §16, except iOS push):**
  - photos and files, through `/api/upload` into the thread's folder (§16.1), and files made by the agent sent back (§16.7);
  - voice messages, through the speech sidecar (`/api/transcribe`, §16.6);
  - `/night add <task>` and `/night status` (§16.8);
  - push opt-in verified on iOS *(not yet run)*.
- **Phase 3:**
  - Work threads on a repository chosen from the phone, with approvals: superseded by and built under specs/DREAMFERENCE_RAGON_CHAT_REPOS.md (every forge repository, a worktree per thread on `phone/<thread>`, ~~repo work on Telegram and Discord only inside the Mini App or the `ragon web` link~~ (2026-12-30, replaced by 0.1 / Views); `ragon-rs/web/src/chat_repos.rs`, `ragon-rs/chat/src/repo_notice.rs`);
  - other messengers: Signal shipped in `ragon-rs/signal/` ([RAGON_SIGNAL](./DREAMFERENCE_RAGON_SIGNAL.md)); Discord specified in [RAGON_DISCORD](./DREAMFERENCE_RAGON_DISCORD.md).

## 14. What was built (Phase 1, branch `chat/messengers`,; merged with §15)

**Built:**

| Piece | Where |
|---|---|
| The bridge: hub, link to `ragon web`, renderer and splitter, state files, CLI | `ragon-rs/chat/` (crate `ragon-chat`), `src/{hub,agent,render,store,cli}.rs` |
| Telegram adapter | `ragon-rs/chat/src/telegram.rs` |
| Matrix adapter | `ragon-rs/chat/src/matrix.rs` |
| `ragon chat …` in the launcher | `ragon-rs/src/chat.rs`, one branch in `ragon-rs/src/lib.rs`, one dependency line in `ragon-rs/Cargo.toml` |
| `ragon-admin matrix …` | `dreamference/chat/matrix_homeserver.py`, wired in `dreamference/cli/dreamference_cli_controller.py` |

**Where it departs from the design above:**

- **The command is `ragon-admin matrix`,**
- **The loopback proxy is decided:** two user units with `systemd-socket-proxyd` (§5.2), not a forwarder inside the bridge, so the homeserver stays reachable from the phone whether or not the bridge runs.
- **The image is pinned by digest:** tuwunel `v1.9.3@sha256:678b7f53…`, a multi-architecture index with arm64 and amd64.
- ~~**A message that cannot steer a running turn** is queued and starts the next turn, with a one-line notice ("Noted: this goes in as soon as the current answer is done").~~ (2026-12-30, replaced by 0.1 / Views)
- **`requestUserInput` with several questions** is answered empty and the chat asks the user to answer it at a computer. ~~The same refusal applies to a secret question.~~ (2026-12-30, replaced by 0.1 / Views) A single secret question follows Views.
- **`ragon chat status` does not list running turns,** which needs the bridge's own state. It names the messengers, the paired users and whether the unit runs.
- **The `[chat]` settings of §10 are read** from the user-level config file's `[chat]` table.
- **Telegram starts even when Telegram does not answer at boot.** The poller backs off and retries, and only a refused token (`Unauthorized`) is reported as needing `ragon chat telegram setup`.
- **Approvals live in the bridge's memory.** One pending when the bridge restarts is forgotten by the bridge. In a one-to-one chat the bridge notes in `open-cards.json` that a card was open: a yes, no or number sent as the first message after the restart is answered "That question expired when the bridge restarted" and is no prompt, and the chat's next card asks for its code. The app-server's request stays open until another client (the web UI) answers it or the turn ends.

**Verified (on stand-ins only):**

- **`cargo test`** in a copy of `ragon-rs/chat` beside `web/` and `airgapped/`: **47 tests**, and `cargo clippy --all-targets` is clean.
  - 19 unit tests: renderer, splitter, state files, CLI helpers, the air-gap reading.
  - 11 hub tests against a scripted agent: threads, `/new`, `/use`, steering and its fallback, approvals with every payload of §3, timeouts, the air gap pausing Telegram only, reconnect recovery, stop, failures.
  - 11 Telegram tests against a stand-in Bot API (axum): pairing, strangers, groups, drafts with the stop button and the typing fallback, HTML with the plain-text fallback (approvals included), splitting, buttons, rate limits, starting while Telegram is unreachable, no token in errors.
  - 5 Matrix tests against a stand-in homeserver: invites, encrypted and crowded rooms, the first sync, formatting, typing, reactions, one room per user, `next_batch`.
  - **1 end-to-end test** through the real `ragon-web-server` (its sign-in, `/ws` relay and bridge policy) to a stand-in app-server on a Unix socket:
    - the chat's `prompt: ask` arrives as the composed prompt in an Ask folder;
    - an approval's answer passes the policy's pending check;
    - after `ragon web` restarts (new in-memory sessions), the bridge signs in again and resumes the thread.
- **Python:** 8 tests for `ragon-admin matrix` with Docker, systemd, Tailscale and the homeserver replaced. The whole suite: 913 passed, with the same 13 failures `main` has on this machine, all tests that run the installed `ragon` binary.

**Not verified:**

- **Nothing of Phase 0 (§11) has run.** No real Telegram, no real tuwunel, no Element X, no Tailscale (not installed on this machine), no phone.
- **The launcher was not compiled.** The Codex workspace was not built, so `ragon chat` routing in `ragon-rs/src/lib.rs` and `src/chat.rs` is untested. It mirrors `ragon web`'s routing line for line.
- **The user units** (`ragon-chat.service` and the proxy units) were written only in tests and never started.
- **`ragon chat telegram setup`'s terminal path** (consent, the token with echo off) was not run.
- **Privacy, still to decide:** a Telegram thread is an Ask thread with `/apps` and `docs_*`, so mail and file contents can reach Telegram's servers in an answer. The warning says so. A Telegram-specific prompt without those tools is a possible Phase 2 step if the user wants it.

## 15. Merged, off by default (branch `messengers/optional`)

The user decided that the messenger bridges ship with Ragon, are off by default and are turned on per machine by a command. This section records what merging into `main` changed, together with Signal (SIGNAL §17).

**The command surface stays as built.**
- `ragon chat …` is a launcher subcommand, like `ragon web`. The bridge is a library linked into `ragon`, so there is no separate binary to ship.
- The homeserver is `ragon-admin matrix …`, because containers are `ragon-admin`'s.
- There is no `ragon chat matrix` alias: one command for one thing.

**Compiled at last.**
- The launcher workspace, with `ragon-chat` linked in, built in a scratch export of the pinned Codex.
- `cargo test --release -p ragon-chat` ran there: 47 passed. The launcher's 230 tests also passed.
- The end-to-end test through `ragon-web-server` once missed its ten-second wait with the other suites running beside it on a busy machine. Its wait is now thirty seconds; alone, it takes about 6.5 s.
- The built `ragon` routes `ragon chat` (run with a scratch `HOME`): `status` answered, and `start` refused because nothing was set up.
- §14's "the launcher was not compiled" no longer holds.

**Off means off across a reboot.**
- `ragon chat stop` now disables `ragon-chat.service` as well as stopping it.
- `ragon-admin matrix stop` now:
  - turns `tailscale serve` off;
  - disables the proxy socket, not only stops it;
  - stops the container (whose `unless-stopped` policy keeps it stopped).
- `start` turns each of these on again.
- Nothing in the installer, Night Shift or `node enable` starts either one.

**The egress audit names each bridge that is on** (`EgressAudit.declared_exceptions`):
- the chat bridge's user unit, when it is enabled with a Telegram token (Telegram's Bot API, outside the trace);
- the Matrix proxy socket, when it is enabled (offered to the tailnet by `tailscale serve`; with push on, push notifications can leave).

With Matrix alone, the chat bridge talks only to loopback and is not an exception. With every bridge off, the audit names nothing, and the report is what it was before the bridges existed. Each case is tested.

**Release packaging.**
- Nothing new ships for Matrix and Telegram. `ragon-chat` is inside `ragon`, `ragon-admin matrix` is in the wheel, and the tuwunel image is pinned by digest and pulled only by `ragon-admin matrix start`.
- The release job runs the crate's tests in the build's export.

**Not verified:** everything §14 lists, apart from compiling the launcher. Also not run: the live egress audit with any bridge on, which needs the model server.

## 16. After the first mornings of real use

The owner's Signal thread (specs/DREAMFERENCE_RAGON_SIGNAL.md §19) showed what a phone chat needs that a browser tab does not. `ragon chat` gets the same fixes; each part is its own branch.

### 16.1 Images and other attachments (branch `chat/images`)

- **Telegram:** a photo (its largest size) or a document is downloaded with `getFile` (the Bot API's limit is 20 MB), its caption taken as the text. Voice and audio, video, video messages, animations, stickers, locations, contacts and polls are not taken, and the bridge says so in one line ("I can't take a voice message here, so it was dropped; …").
- **Matrix:** `m.image` and `m.file` are downloaded from the homeserver's authenticated media endpoint (`/_matrix/client/v1/media/download`, then the older `/_matrix/media/v3/download`), with the Matrix 1.10 caption (`body` beside a `filename`) as the text; `m.audio`, `m.video`, `m.location` and anything else are named as dropped.
- **The hub** (`attachments.rs`) uploads each file into the thread's Ask folder through the link (`AgentCommand::Upload`, `/api/upload?read=1` with the link's cookie, over HTTP beside the socket), then builds the turn as the Signal bridge does: an image as `localImage` when the served model takes images, its text as `[Screenshot text: …]`, a file named; with nothing usable, "I can't read this image; describe it or paste the text." and no turn. ~~Queued inputs are merged into one turn (their texts joined, then their images).~~ (2026-12-30, replaced by 0.1 / Views)
- **`ragon web`** reads an image's text with Tesseract (`ocr.rs`) and says whether the served model takes images (`vision`, from the catalog's `input_modalities`, which the launcher writes from the model server's `/model_info`). `ragon chat start` says how to install Tesseract when it is missing.

### 16.2 A new thread after a long silence (branch `chat/fresh-thread`)

~~By default (`new_thread_after_hours = 0`), a message after any silence continues the current thread. Use `/new` to start fresh. The agent compacts context as needed within the same thread. An explicitly saved value still applies. With a positive value, a message after that many hours without the conversation moving (the user's last message or the last answer, `last` per chat in `threads.json`) starts a new thread, with one line: "New thread (the last message was … ago); /use 2 to go back." Never while a turn runs or messages wait for one; `/use` counts as moving. The `[chat]` settings are read again every minute (`ragon_web_server::chat_settings`, shared with `ragon web`'s `/api/chat/settings`, which the Signal bridge asks).~~ (2026-12-30, replaced by 0.1 / Views)

### 16.3 An answer's bounds, the phone prompt, and the answer the phone gets (branch `chat/bounds`)

- ~~**Bounds and the final turn:** as the Signal bridge (specs/DREAMFERENCE_RAGON_SIGNAL.md §19.3), the hub watches each turn (`limits.rs`, from `item/started` and `item/completed`) every 250 ms: past a bound it steers "answer now", 30 s later it interrupts and starts a final turn without tools, and a final turn past 90 s ends with what it wrote and one line.~~ (2026-12-30, replaced by 0.1 / Views)
- ~~**The phone prompt:** threads start with `prompt: "chat"` (falling back to `ask` on a `ragon web` that refuses it), in a scratch folder named `ask/chat-<hex>`. Their config (`promptThreadConfig.chat` in `ragon-rs/web/policy.json`) sets `approval_policy = "never"`: an approval would hold a phone answer until the owner replies, and the sandbox already has the network unless `/airgapped on` (an escalated `curl` for the weather became a YES/NO on Signal). The prompt puts `ragon-search --read` first for anything dated and forbids `require_escalated` for the network.~~ (2026-12-30, replaced by 0.1 / Views)
- **The answer:** the turn's final message, or its last; a short last word after a longer earlier message ("The answer above stands.") brings that message with it, because the phone shows only the answer (2 of 56 Ask turns ended so).

### 16.4 Quick follow-ups (branch `chat/merge-quick`)

~~The hub already steered a message into a running turn and merged the ones that could not steer into one turn when it ended (§3). Two changes:~~ (2026-12-30, replaced by 0.1 / Views) Queued inputs keep their images (§16.1). ~~The final turn after a time-out (§16.3) is never steered into: a message then waits for the next turn.~~ (2026-12-30, replaced by 0.1 / Views)

### 16.5 Telegram's AI-bot platform, Phase 1 (branch `chat/telegram-phase1`)

Topics as threads (a conversation per `telegram:<chat>/<topic>`), rich messages built from blocks (off by default), approvals with colour, a used state and nonce ids, and the partial answer kept on stop and on a time-out in every bridge: specs/DREAMFERENCE_RAGON_TELEGRAM_MOONSHOT.md §14. Approval ids are nonces for Matrix too.

### 16.6 Voice messages (branch `chat/voice`)

Telegram's `voice` and `audio` and Matrix's `m.audio` are downloaded like images and transcribed through the link (`AgentCommand::Transcribe`, `/api/transcribe` with the link's cookie) instead of being dropped; the hub says "Heard: …", adds the text to the question, and on a failure says so and asks nothing for a recording alone (SIGNAL §19.5 has the same rule). Video, video messages, stickers and the rest are still named as dropped.

### 16.7 Files back (branch `chat/files-back`)

As SIGNAL §19.6: after a completed answer the hub lists the files the agent changed during the turn (`AgentCommand::MadeFiles`), offers each one the answer names (not the user's uploads, at most three) as the bridge's own approval ("Send it" / "No": Telegram buttons, Matrix ✅/❌ or yes/no), and on "Send it" fetches it (`MadeFile`) and sends it: Telegram `sendDocument` (50 MB), Matrix an upload to the homeserver and an `m.file` (20 MB). Too large: named and kept. Nothing is offered at `/airgapped on`, and `ragon web`'s `/api/ask/file` refuses at a user-level `on`.

### 16.8 Night Shift from the phone (branch `chat/night`)

As SIGNAL §19.7, in the hub: `/night add <task>` (the last exchange read back with `thread/turns/list`) is the bridge's own approval: "Queue it" / "Cancel" for one repository, the repositories' names and "Cancel" for several (Telegram buttons, Matrix numbers or yes/no), and only the answer queues it through `ragon web` (`AgentCommand::Web`). `/night status` reads the queue. Every five minutes the hub looks for new reports and sends each to the account’s eligible private messengers. ~~Every chat of the messengers `[chat] night_report_to` names (Signal and Matrix by default; Telegram only when named, because the report's repository and task names would then be on Telegram's servers)~~ (2026-12-30, replaced by 0.1 / Views), once (`~/.ragon/chat/night-report-seen`). `ragon web`'s routes are `night_phone.rs`.


### 16.9 Speed

As SIGNAL §19.8, for every `chat` thread whatever the bridge: no `image_search` (`promptThreadConfig` in `ragon web`'s policy, on start and resume), and the phone prompt searches only when the answer needs it and runs commands with `exec_command`, never through Code Mode's `exec`. The Telegram thread (20.6 s) had spent three calls on a missing `ragon_fetch` tool and a failed `exec` script. Telegram already streams answers in drafts; Signal now streams them by edits.

---

## 17. The source channel (proposal, for the 1.0 backlog; nothing here is built)

Owner decision 2026-11-06: when the user talks to Ragon through Telegram, Signal or another messenger, Ragon needs to know the source. Today the `chat` prompt (§16.3) says "a phone chat (Signal, Telegram or Matrix)" and nothing more: the model cannot tell which one, and a terminal or web thread says nothing at all.

### 17.1 Decisions, stated first

1. **Every inbound message has a channel**, one of `terminal`, `web`, `desktop`, `telegram`, `signal`, `matrix`, `discord`. The set is closed; a new bridge adds a name here first.
2. **The bridge, not the model, names the channel.** The agent never infers it from the text. A message cannot change its own channel.
3. ~~**The channel reaches the agent as one fixed line** (§17.2), put in the thread's context when the thread starts, so it is in every later turn without being repeated.~~ (2026-12-30, replaced by 0.1 / Views)
4. ~~**The channel is recorded with the session** (§17.3): the thread keeps it for resume and for the record.~~ (2026-12-30, replaced by 0.1 / Views)
5. **Reply rules per channel are one table** (§17.4), shared by the prompt, the formatters and the tests. The prompt carries the short form; the bridge's formatter enforces the hard limits whatever the model wrote.
6. **The channel line is a fact about delivery, not a grant.** It never widens what the agent may do; a stricter table row narrows the reply, not the policy (sandbox, approvals and `/airgapped` stay as they are).

### 17.2 The line the agent sees

~~A fixed template, one line, filled from the table; the same words for every thread on that channel, so the prompt cache stays warm:~~ (2026-12-30, replaced by 0.1 / Views)

~~`This conversation is on <Channel>; <rules>.`~~ (2026-12-30, replaced by 0.1 / Views)

~~For example, Telegram: "This conversation is on Telegram; reply in short plain-text messages, no tables, no long code; the user cannot run commands from here." The line is carried by the system prompt's channel slot when the prompt is `chat`/`chat-work` (the named prompts in `docs/dev/prompt.md`), and by the first user line (`[channel: telegram]` followed by the message) for a thread whose prompt has no slot. `terminal`, `web` and `desktop` threads get a one-word line (no rules) or none; their text is unchanged. A thread resumed on another channel gets a new line at its next turn ("This conversation moved to Signal; …"), because the old rules no longer apply.~~ (2026-12-30, replaced by 0.1 / Views)

### 17.3 Recorded with the session

- ~~**Bridge state.** `threads.json` (§3) and the Signal bridge's state keep `channel` beside each chat's thread ids; it is written when the thread is created and when it moves.~~ (2026-12-30, replaced by 0.1 / Views)
- ~~**Thread metadata.** `thread/start` takes `channel` (next to `prompt`); the app server stores it in the thread's metadata, so `thread/resume`, the rollout's session header, Night Shift reports and the web UI's thread list show where the conversation happens.~~ (2026-12-30, replaced by 0.1 / Views)
- **Turns.** Each `turn/start` from a bridge carries the channel too, so a thread used from two places records which turn came from which.
- **Not recorded:** the chat id, number or username. The record names the messenger, never the person's account on it.

### 17.4 Per-channel reply rules

| Channel | Length | Formatting | Attachments | The agent must not |
|---|---|---|---|---|
| `terminal` | none | Markdown, tables and code blocks | files by path | (none beyond the policy) |
| `web`, `desktop` | none | Markdown, tables, code, images | files and images shown inline | (none beyond the policy) |
| `telegram` | split at 4,096; keep an answer to a few short messages | the renderer's subset (§3): bold, italic, code, links; no tables | offered, sent only after the user says yes (§16) | ~~mention approval buttons it cannot see;~~ (2026-12-30, replaced by 0.1 / Views) paste long code; assume the user can run commands |
| `signal` | split at 2,000 UTF-16 units; over eight parts becomes `answer.md` | plain text with style ranges (SIGNAL §9); no tables | `answer.md` or a named file, after yes | send a clickable approval link; ask for a link to be opened to approve; paste long code |
| `matrix` | split at 16,000 | `formatted_body` subset; no tables | as Telegram | as Telegram |
| `discord` | split at 2,000 characters | Discord Markdown subset (DISCORD spec); no tables | as Telegram | as Telegram; mention `@everyone` or any role |

For phone input, keep answers short and avoid clarifying questions (§16.3). The user cannot run commands from the chat. ~~Approvals are a plain yes/no question in the chat, never a link~~ (2026-12-30, replaced by 0.1 / Views). Show every approval choice available in the app, using the controls the private view supports. Limits come from the bridges' own constants; the table is the single place a change is written down, and a test (§17.6) compares it with the code.

#### Citations are links where the channel allows

Owner addition 2026-11-06 09:40: today a Telegram reply ends with a plain `[1] AccuWeather — Lisbon forecast` that cannot be tapped. The agent keeps producing the numbered `[n] title` form with the URL beside it; the **bridge** turns it into the channel's link form, after splitting and before sending:

| Channel | Citation form |
|---|---|
| `telegram` | `parse_mode=HTML`, `<a href="URL">title</a>`; every other character of the text HTML-escaped (`<`, `>`, `&`, and quotes in the URL); `disable_web_page_preview` on |
| `discord` | Markdown link `[title](<URL>)`; `_`, `*`, `[`, `]` in the title escaped; embeds suppressed |
| `matrix` | `formatted_body` with `<a href="URL">title</a>`, title escaped; the plain `body` keeps `[n] title URL` |
| `signal` | the URL on its own line after the title, no markup (Signal makes a bare URL tappable); no style range over it |
| `terminal`, `web`, `desktop` | the existing rendering |

A title containing `<`, `&` or `_` must come out as the same visible text on every channel, never as markup.

### 17.5 What changes in code (the 1.0 backlog)

1. ~~**Bridges tag messages:** `ragon-rs/chat` (Telegram, Matrix, Discord) and `ragon-rs/signal` set `channel` on `thread/start` and `turn/start` (`hub.rs:774`, `bridge.rs:264`) and in their state files.~~ (2026-12-30, replaced by 0.1 / Views)
2. ~~**Launcher / app server:** a `--channel <name>` flag, or `DREAMFERENCE_RAGON_CHANNEL`, which the bridges set for a thread they open; validated against the closed set; stored in the thread's metadata and the rollout header. Terminal, web and desktop set theirs by default.~~ (2026-12-30, replaced by 0.1 / Views)
3. ~~**Prompt:** the channel line (§17.2) as a slot in `ragon-rs/prompts/chat.md` and `chat-work.md`, filled from one table in `ragon-rs/src/prompt.rs`; `docs/dev/prompt.md` names it.~~ (2026-12-30, replaced by 0.1 / Views)
4. ~~**Tests:** one per bridge (an inbound message opens a thread carrying its channel and the line reaches the prompt), one for the launcher (flag and env, an unknown name refused), and one comparing §17.4's limits with the bridges' constants.~~ (2026-12-30, replaced by 0.1 / Views)
5. **Citations as links:** each bridge's formatter converts `[n] title` + URL into the channel's form (the table under §17.4); one test per bridge for the conversion and one for escaping a title containing `<`, `&` or `_`.
6. **Docs:** `docs/dev/messengers.md` one line; `AGENTS.md` no change.

### 17.6 Open points

- Whether a thread started on a phone and opened in the web UI keeps the `chat` prompt's rules (this section says the new line replaces them at the next turn; the prompt itself stays).
- Whether `terminal` gets a line at all (the cache cost is one line).

### 17.7 What each channel can show (the capability matrix, proposal)

What the bridges send today is in the first column of notes; "can" means the platform offers it and no bridge uses it yet. Rows the bridges already use are marked **built**.

| Capability | terminal | web, desktop | `telegram` | `signal` | `matrix` | `discord` |
|---|---|---|---|---|---|---|
| Formatting | Markdown | Markdown, tables | bold, italic, code, fences with language, links, quotes, spoilers (HTML subset, **built**: bold, italic, code, links; fall back to plain text when Telegram rejects the entities) | style ranges: bold, italic, monospace, strikethrough, spoiler; no links, no quotes, no fences | `formatted_body` HTML subset: all of Telegram's, plus lists and headings | Discord Markdown: bold, italic, code, fences with language, quotes, spoilers, `[t](<url>)` |
| Tables | yes | yes | no (monospace fence or image) | no | no | no |
| Message limit | none | none | 4,096 | 2,000 UTF-16 units | 16,000 | 2,000 (the bridge splits at 1,900) |
| Inline buttons | no | yes | callback and URL buttons (**built**: approvals, repo notices) | no | no (reactions ✅ ❌ and numbered replies stand in, **built**) | buttons and selects (**built**: approvals, link button) |
| Edit a message for live progress | redraw | live | `sendMessageDraft` preview and edits (**built** for drafts) | edit of the status line (**built**, `--edit-timestamp`) | edit event (can) | edit (can) |
| Files and images with a caption | by path | inline | `sendDocument` (**built**), photos with caption (can) | attachments with a message (can; **built** for `answer.md`) | `m.file` (**built**), `m.image` (can) | attachment (can) |
| Typing indicator | spinner | spinner | `sendChatAction` (**built**) | typing (can) | typing (**built**) | typing (**built**) |
| Embedded web UI | n/a | is the web UI | Mini App button (**built**, "Open Ragon") | none | widget (can, not planned) | activity (can, not planned) |
| Reactions | none | none | can | can | read ✅ ❌ (**built**) | can |

A cell marked "no" is a hard limit; the agent's form (§17.8) never relies on it.

### 17.8 The neutral answer form

The agent writes Markdown, and the **bridge** reads the answer as a short list of blocks. The model never writes channel markup (raw HTML and `<tg-button>` in its text stay text, as `blocks.rs` already enforces for the web). Seven blocks:

| Block | The agent writes | Rich channel (Telegram, Matrix, Discord, web, desktop, terminal) | Medium (Signal) | Plain (any channel where a send fails, or a limit is hit) |
|---|---|---|---|---|
| `text` | paragraphs, lists, bold, italic, inline code | native formatting | style ranges | the text, markers removed |
| `code` | a fence with a language | native fence with the language | monospace style range; over 12 lines, `answer.md` offered | the code indented by four spaces |
| `citations` | `[n] title` plus its URL | link (§17.4) | title, then the URL on its own line | `[n] title URL` |
| `choice` | a question and two to five options | buttons (Telegram, Discord); web and desktop buttons | numbered list, "reply with the number" | numbered list, "reply with the number" |
| `progress` | none: the bridge makes it from the turn's events | one message edited in place | the status line edited, then replaced by the answer | one "working on it" message, then the answer |
| `attachment` | a file path the turn made | file with caption, sent only after yes (§16.7) | the file after yes | the path and "I can send it if you say yes" |
| `image` | an image path, or a search result | photo with caption (Telegram, Matrix, Discord); inline on web | attachment with the caption as its message | the caption and the source URL |

A queued phone turn shows its queue position in its one “Still working” message, 20 s after its question; KakaoTalk's callback says so itself, without the position. The time in the queue does not count toward a final turn's 90 s, except in KakaoTalk's window (#5776).

Degrade rules: (1) a block a channel cannot show moves one column to the right, never dropped; (2) a table is a `code` block of aligned columns when it fits the limit, an `attachment` (`table.md`) when it does not; (3) a diff is a `code` block, an `attachment` over the limit; (4) splitting never cuts inside a block's markup (a fence is closed and reopened, a link is kept whole); (5) when the platform rejects a send, the same block is sent once more as `plain`; (6) text a bridge cannot parse is escaped, never passed as markup, and a title with `<`, `&` or `_` shows the same text on every channel (§17.4).

### 17.9 What only a button may do

Buttons exist only where §17.7 says so, and only the bridge renders them, never the model's text (§17.4's "never a link" stays: a button carries an id the bridge issued, not a URL that acts).

| Action | Button needed | Confirmation |
|---|---|---|
| Apply a patch to the user's checkout | yes: "Apply" and "Not now" | the button press is the confirmation; the message names the repository and the files; one use, the press disables the buttons |
| Run the tests or any command | yes | the same, plus the command shown in full |
| Open the thread in the web UI | a URL or Mini App button, no confirmation (it only opens a page behind the user's own sign-in) | none |
| Approve a plan | yes: "Approve", "Change", "Cancel" | the press; "Change" opens a reply for the edit |
| Send a file, queue a night task | yes (already built, §16.7, §16.8) | unchanged |

Where a channel has no buttons (Signal; Matrix without a widget) ~~the same action is a plain yes/no question in the chat, as §16 says today~~ (2026-12-30, replaced by 0.1 / Views), offer the request’s choices as numbered replies. Nothing runs on a bare "ok" that does not answer the one pending question. On Discord a button works only for the user the bridge is paired to; a press by anyone else is refused and logged. A button older than the turn that made it, or one whose repository has changed since, answers "that is out of date" and does nothing.

### 17.10 Acceptance

One golden test per block per bridge (`ragon-rs/chat` for Telegram, Matrix and Discord; `ragon-rs/signal`), each feeding the same Markdown fixture from `ragon-rs/vectors/` and comparing the bytes the bridge would send (the request body, not a mock's call count): `text`, `code`, `citations`, `choice`, `progress`, `attachment`, `image`, which is 28 goldens. Beside them: one test per degrade rule (§17.8, 1 to 6) on the longest bridge limit; one that the matrix's limits and the bridges' constants agree (extends §17.5.4); one per §17.9 row that the press does what the table says and a stale press does nothing.

### 17.11 What changes in code (added to §17.5)

7. **A block reader** in `ragon-rs/chat/src/blocks.rs` (it already turns Markdown into the web's blocks) shared by the three bridges, and the same reading in `ragon-rs/signal/src/format.rs`.
8. **Per-channel writers** for each block, one function per block and channel, the rows of §17.8.
9. **Buttons** for `choice` and the §17.9 actions on Telegram and Discord; reply numbers elsewhere.
10. **Photos** (`sendPhoto`, `m.image`, a Discord attachment) for `image`, with the caption.
11. **The 28 goldens** and the degrade tests of §17.10.

## Views

### Coordinator and its views

Every account has one permanent Ask session named **Coordinator**, number **0**. Views covers a person's private chats. With accounts enabled, only a private chat with a current binding confirmed by the primary for that account is a view (in the hub, the `is_owner` check). An unconfirmed or revoked pairing grants no view. With accounts disabled, every currently paired private chat of that OS user’s bridges belongs to the one owner and has access to the whole Coordinator. Every paired messenger starts on Coordinator. There is no per-messenger opt-out. When accounts are off, each operating-system user owns a separate Coordinator and list. Two bridges run by the same user share them. A second person on the node has a separate conversation.

The account store in `ragon web` on the primary node owns the session list, the session each view shows, activity, unread counts, history, files, turn queue and approvals. Bridges hold no conversation state. Signal may retain keys, handled-message stamps and transport counters for delivery and deduplication. These contain no conversation content or session selection. (proposed; the owner's answer is awaited, 2026-12-30) A second node reads through the primary and keeps no copy. The primary always hosts Coordinator and its list, even when another node has spare capacity. Other sessions follow ordinary placement. An ordinary primary move carries the account data and preserves the numbers. If the primary is busy or down, show one line offering a retry or `/new` for a temporary session on another node. Leave the question unanswered.

Coordinator is a regular Ask session. It uses the account's ordinary model, advisor, memory, web search, tools and approvals. The air gap governs tool access. Every Work session has its own branch and belongs to one repository and account. It appears in the shared list. On any view, `/repo` opens that same Work session. Code may be shown on each of the owner's private views. Telegram and Discord store code and any passwords typed there on their servers. Signal uses ordinary Ask limits too. The phone-specific 180-second answer, 25-tool-call and 60-second command bounds retire. Kakao’s 150-second callback budget remains a transport deadline. (proposed; the owner's answer is awaited, 2026-12-30)

The app and web pin Coordinator first, mark it as the messenger conversation and mark each message with its source. Writing there starts an ordinary turn. Each keeps its usual startup behavior. The terminal starts as usual. On request, `ragon threads list` lists Coordinator as 0 and `ragon resume 0` opens it. A remote attachment that drives Coordinator must authenticate as the owning account. Administrators can watch Coordinator read-only under S23, just as they can watch any other session. Each watch is audited on the primary. See [Remote sessions: watching a linked host](../docs/nodes/remote-sessions.md).

### What gets delivered

Send the answer, even a late one, only to the view that asked. Show typing indicators and the approval prompt there too. When someone writes from a returning view, show one short count line before the answer, for example “4 messages elsewhere since you were here.” Never summarize the intervening messages. On first pairing, send one welcome line with the count. Show past messages on request. Unpairing removes the view and leaves the sessions intact. Where supported, the unpair command may ask the messenger to delete its copies.

Deliver the authenticated source view to the agent alongside each incoming message, including a queued or steered message. Keep the session's opening text free of messenger names. For phone input, use phone style and answer without asking clarifying questions. Use app style for app input. Each adapter formats, splits and renders within its own limits. Edits replace queued text until its turn starts. After that, ignore the edit and say so in one line. Messenger deletions leave node history intact. Reactions and read marks stay outside session history.

Each thread has one queue with room for five waiting messages across views. Steer a follow-up from the running turn’s own view into that turn if possible. Queue it if steering fails. Always queue another view’s message. Serve waiting messages separately in arrival order. (proposed; the owner's answer is awaited, 2026-12-30) Give a waiting view one line. Return each answer to its own asking view. Any view of the account can stop the running turn. Tell the asking view “stopped from <view>.” Ask approvals on the originating view. Accept the first answer from any of the account's views. Offer all the app's choices, including once and for this session. At ten minutes decline an unanswered request and say so where it was asked. Every paired private view accepts secret questions. Exclude secret answers from stored turns and search indexes so history, export and agent search cannot replay them. (proposed; the owner's answer is awaited, 2026-12-30)

Files belong to the session. Deliver a generated file only where requested. Other views get its name and can request it by number. Voice notes and photos contribute their text and file to the same session. A messenger without voice support says so.

Night Shift results, automation results and node alerts go once to every paired private messenger of the account. Record each as a note in Coordinator. It starts no turn and leaves every view on its chosen session. At air gap `on`, only Matrix and the app receive these notices. Deliver deferred notices with their original times when the gap goes off. Keep the existing per-messenger air-gap checks. At `on`, a messenger that leaves the machine gets no shared content, including the catch-up line. Matrix keeps working. If Coordinator becomes air-gapped while selected on an off-machine messenger, say so in one line and wait on Coordinator. Treat sync notices as node alerts for delivery to every eligible private messenger. (proposed; the owner's answer is awaited, 2026-12-30)

Before showing anything on an off-machine view, check each source session’s effective air-gap level, including for agent retrieval. Withhold an `on` session’s answers, counts, names, snippets, files and approval details through every command, including `/history`, `/find`, `/file`, `/threads`, `/status` and `/approvals`. Omit protected results even when a different session is selected. If the level cannot be verified, withhold content. For a selected session other than Coordinator at `on`, do not send the message, leave the session and start a fresh one on the next message.

### Commands on every messenger

| Command | Result |
|---|---|
| `/home` | Switch this view to Coordinator. After four hours without a message on this messenger, return it to Coordinator with one line. Set `[chat] home_after_hours` to change this interval or to 0 to disable it. |
| `/new`, `/use N` | Create and select a session, or select an existing one, on this messenger alone. Other views keep their selection. Prefix every answer outside Coordinator with its session number. |
| `/threads` | List the account's ten most recently used phone and app threads, including Ask threads from the web. Show their fixed short numbers and last-used views. Each number identifies the same session everywhere and is never reused. |
| `/history N` | Show the last N messages of this session verbatim with view and time. Default 5, maximum 20. |
| `/find` | Search the account's own sessions. The agent can also search this session's old turns through a tool. |
| `/file N` | Retrieve the numbered session file on the requesting view. |
| `/forget` | From any view of Coordinator, ask the user to type `FORGET`. Erase Coordinator's contents and its on-node history file. Keep the same empty Coordinator. |
| `/delete N` | Delete a session other than Coordinator after typed confirmation. Retire its number forever. Return each affected messenger to Coordinator with one line. |
| `/approvals` | List pending requests with numbered choices so another private view can answer. Then list standing grants the owner can clear. (proposed; the owner's answer is awaited, 2026-12-30) |
| `/name` | Rename a session other than Coordinator. Its initial name comes from its first message. Coordinator's name is fixed. |
| `/status` | Show this view's session number and name, the running turn and originating view, the queue length and air-gap level. |
| `/stop`, `/night` | Stop the running turn from any view, or queue Night Shift work for the account. |
| `/help` | List the commands in at most two short messages. |

### Groups and messenger details

Groups follow MESSENGER_GROUPS. A group owns a separate session. Even for a tag from the owner, no group command (including `/use`, `/threads`, `/history`, `/find`, `/file`, `/forget`, `/approvals` or `/repo`) can select, disclose or change a private session. Private files, secret questions, standing approvals and connected apps never reach the group or another person. GR-7 allows the owner or a named member to answer a group task’s own request. GR-9 gives other participants answers only, and GR-10 checks the sender’s role on every turn. Reach a group’s session only from that group and the app. It stays out of personal lists and private `/use` selections. Signal uses Note to Self and keeps the 🐦 marker. Explain during setup that a disappearing timer clears the phone's copy while the node retains history. Matrix keeps one room per user. Discord uses direct messages only. KakaoTalk, WeChat and WeCom follow the law when they ship. A WeCom team bot is a group.

Each topic in the paired private Telegram chat binds to one shared session by fixed number. Creating a topic creates a session. Closing the topic leaves the session in the list. The main chat outside topics shows Coordinator.

### Retention and upgrade

Create Coordinator with the account. Only confirmed removal of the account removes Coordinator along with its data. Back up and restore Coordinator and the list with their numbers. Only the account itself can export the full history with `ragon threads export 0`. Use one permanent Ask folder. Move files older than 90 days that no later turn used into its archive subfolder. Never delete them automatically. Use ordinary Ask compaction and notify the triggering view in one line. The full history stays scrollable in the app and searchable on the node.

At the first 0.9.13 start, promote the most recently used thread to number 0. Move the other messengers to it. Keep older threads and assign fixed numbers in order of last use. Tell each messenger once in one line. Read the old `threads.json` and Signal state once. Keep them as `.pre-views` backups and cease writing the old tables. Read a saved `new_thread_after_hours` once as `home_after_hours` (#6267). Silence returns a view to Coordinator. It never creates a session.

Refuse a 0.9.12 bridge on a 0.9.13 node with one line asking for an update. On rollback the backups restore the old per-chat tables. Sessions created since the upgrade remain in the app's list.

### Acceptance and release

Every future messenger must pass the same contract before it ships. Put the account conversation store in its own crate behind the web service. Inspect Cargo metadata: the web service uses that crate and neither ragon-chat nor ragon-signal declares it as a direct dependency. Run the bridges with separate scratch state directories and record their writes during the sequence below. Fail if either writes session selections, queues, approvals or history locally, including to today’s threads.json or Signal conversation.json. Restart the bridge and verify its session and history are recovered from the web service. Drive every adapter through Coordinator, `/new`, `/use`, `/home`, `/threads` and `/history`. Compare the resulting states.

Prove Signal and Telegram with real test accounts and Matrix on the node. Use stand-ins for Discord, KakaoTalk and WeChat until live test accounts are available, then repeat live. In each proof ask on one view and continue on another, answer the first view's approval on the second, and use a file there that was sent on the first. Turn the air gap on with an off-machine view and local Matrix. Prove that a second ordinary user on the node cannot see the first person's conversation. Verify that an administrator can watch Coordinator read-only under S23 and that the watch is audited. Repeat with just one session at `on` and another at `off`. Seed distinct names, text, files and approvals in both and check every listing, retrieval and answer on both transports. Try the private commands from a group as owner, named member and stranger, and again from an unconfirmed or revoked private chat. Verify private content is absent and private state unchanged.

Measure message latency before and after against the per-chat thread. The shared Coordinator median may increase by at most 0.5 seconds. Count cached prompt tokens across a messenger switch and verify that the switch does not reread session history.

Start with the spec, followed by the account store in `ragon web`, Signal and Telegram views, migration, remaining adapters, app and web pin, docs. Publish one user page, “One conversation on every messenger,” with the commands. Remove the thread sections from individual messenger pages. Add one line to the site's messenger section only after shipment.

The final December 30 ruling makes Views required scope for 0.9.13. Retain the old-path switch during development. The earlier conditional release default was explicitly replaced. Decision 0.1 lives in this chat spec alone.

### Open points

- Session IDs are global across views (9). Each account has a private list, and every Coordinator is number 0 (1, 27). The round does not say whether fixed nonzero display numbers must also be unique across accounts.
- Migration selects the most recently used thread (19, 81). Coordinator must be Ask (6), and groups must stay separate (17, 49). The round does not specify the selection when a Work or group thread was most recent.
- Silence returns this messenger to Coordinator (14, 54). A Telegram topic stays bound to one session (4, 69). The round does not specify what a message inside an idle topic selects. Likewise, the main chat shows Coordinator (4), while a messenger may switch away with `/use` or `/new` (9, 13).
- The conformance run covers every adapter (85). The release proof names live or stand-in coverage for six messengers (86). It leaves the WeCom release-proof environment unspecified.

### Adapter audit before 0.9.13

The current hub owns a per-chat thread map and silence clock. Signal has its own clock and thread selection. Telegram also selects topics before the hub sees an incoming message. The other five inbound paths below use the hub for thread selection. Transport credentials, platform addresses and formatting serve delivery. The authoritative conversation state moves to the account store.

| Messenger | Current code and state to move |
|---|---|
| Shared hub (all except Signal) | `ragon-rs/chat/src/hub.rs` (`ensure_thread`, `ensure_group_thread`, `save_threads`, `fresh_after_silence`) and `ragon-rs/chat/src/store.rs` (`Threads::started`, `save_keeping_topics`) own per-chat selection, activity, recent lists and persistence. Move these decisions and records into the account store. |
| Signal | `ragon-rs/signal/src/bridge.rs` (`on_message`, `fresh_after_silence`, `threads_text`) owns selection, recent threads, waiting turns and the silence decision. `state.rs` (`Conversation::load`, `save`) persists the selection, recent list, activity and notification cursors. `group_turns.rs` (`thread`) holds separate group threads. Move these conversation records and decisions. |
| Telegram | `ragon-rs/chat/src/telegram.rs` (`open_topic`, `new_topic`, `resolve_topic`, `resolve_repo_topic`) creates or selects topics and remembers the last topic. Move the session and repository bindings. Retire the last-topic fallback. `hub.rs` (`fresh_after_silence`) currently exempts topics. |
| Matrix | `ragon-rs/chat/src/matrix.rs` (`handle`, `group_events`, `reacted`) sends room input and approval replies to the hub. Move room-to-session selection, recent history and pending decisions from the hub. Keep Matrix reaction rendering with the adapter. |
| Discord | `ragon-rs/chat/src/discord.rs` (`on_message`, `on_group_message`) routes input by channel. Move the hub's channel-keyed session, queue and approvals. The private Views surface is the DM. |
| KakaoTalk | `ragon-rs/chat/src/kakao.rs` (`route`, `started`) tracks each chat's outbox and displayed approval choices. Move the pending answer and approval state along with the hub's session selection. Callback delivery remains platform-specific. |
| WeChat | `ragon-rs/chat/src/wechat_ilink.rs` (`handle`, `read_approval_reply`) maps chat-local open approval codes to choices and passes input to the hub. Move pending decisions and the hub's private-session state. |
| WeCom | `ragon-rs/chat/src/wecom.rs` (`handle`, `read_approval_reply`, `send_to_hub`) distinguishes group and private input and maps open approval codes. Move session bindings and pending decisions, keeping the group isolated. |

## Waiting for a sign-in

**Status:** specified for 0.9.13 (tracker #7302), nothing built. It binds the six adapters of `ragon chat`
and every Signal instance. An update should not cause this state at all
([AUTH §18.2](./DREAMFERENCE_AUTH.md#182-an-update-keeps-every-sign-in-and-every-bridge-release-gate-from-0913)).

**Today** the person gets nothing, a general error line, or a wrong text: Signal's line for a changed
account (`NOT_SERVED`, `ragon-rs/signal/src/bridge.rs:2052`) also comes when nobody is signed in.

| Code | When | The sentence |
|---|---|---|
| `sign_in_after_update` | an update ended or could not take over the sign-in (AUTH UK-3, UK-6) | "I cannot answer yet: after an update, you need to sign in to Ragon again on the computer this bridge runs on." |
| `sign_in_after_reset` | an admin reset the password and the person has not signed in since | "I cannot answer yet: your password was reset, so sign in to Ragon on the computer this bridge runs on with the password from your administrator." |
| `sign_in_ended` | the sign-in was ended in any other way, or the reason is not known | "I cannot answer yet: your sign-in has ended, so sign in to Ragon again on the computer this bridge runs on. If your password does not work, ask your administrator." |
| back | the sign-in works again | "I can answer again. Please send your question once more." |

| Rule | Text |
|---|---|
| **SW-1** | **One place decides.** `ragon web` works out the code and gives it to the bridge at `GET /api/bridge/sign-in`: `{"state": "ok"}`, or `{"state": "wait", "code"}`, never the time, with `Cache-Control: no-store`. No bridge keeps the answer, works the code out or makes its own text. |
| **SW-2** | **Who may ask.** The route takes the credential that the bridge uses for `/ws`, checked with the accounts service and not revoked. It answers `wait` only when the sign-in that is missing belongs to the same user, primary and Ragon home as that credential. Every other case, and an owner that is not known, gets the same 403 with no state and no code. So that the owner is known after a sign-out, `ragon web` keeps the user id, the primary's id and the home of the account it served last in `last-account.json` (`0600`) in its state folder; the next sign-in replaces it in the same write as `served-account.json`. Signal's older `device-cookie` names no user: that bridge says only "I cannot answer at the moment." |
| **SW-3** | **When it is a wait.** Nobody is served, or the served account's session is refused by the primary and cannot be renewed. A primary that does not answer, a stopped model and a refused bridge key (401) are not waits; they keep their own states and lines. |
| **SW-4** | **The reason must be certain for this very session.** From 0.9.13 the primary stores with each session it ends why: `reset`, `signed_out`, `removed` or `replaced`. `ragon web` asks with the session's own refresh token, only at the primary it was made at and after the proof of AUTH §11. The primary looks it up without renewing, changing or logging anything, and answers the reason only. `reset` gives `sign_in_after_reset`. The result `refused` or `ended` in `sign-in-update.json` of the same home and user (AUTH §18.2) gives `sign_in_after_update`, but only when the missing session has the number stored there. `last-account.json` keeps that number too. 0.9.13 keeps every web sign-in on disk with its number, and older releases kept one in memory only. So when no number is on disk for the served account, the missing session is the home's own. Everything else gives `sign_in_ended`: also a session that an older release ended, although its account must still choose a new password, because that does not say why the session ended. |
| **SW-5** | **When the bridge asks:** when `/ws` refuses it, when a turn fails because of the sign-in, and every 30 s while it waits. A working bridge makes no extra request for a message. The sentence arrives within one minute of the message, in place of any general error line. |
| **SW-6** | **Once an hour for each conversation,** whatever the code, also across a restart. The bridge reserves the hour under one lock and on disk before it sends, so two workers cannot both send. A crash in between costs that one sentence: the person hears nothing until the next message after the hour. |
| **SW-7** | **What is stored:** the conversation's id, the user id, a hash of the pairing's key, the code and the time, in `sign-in-wait.json` (`0600`) in the bridge's state folder. Nothing of the message is queued, stored, logged or forwarded, and its attachments are not fetched. A row counts only for the same user and the same pairing. Unpairing removes it, and a new pairing starts empty. |
| **SW-8** | **Who gets it.** Only a private conversation that is paired to the waiting account now, and only when its sender is allowed to ask; the bridge checks both before the sentence and before the "back" line. A stranger gets what AUTH §14.1 gives them and no word about a sign-in. A person whose own account works gets their answer as usual. No sentence names an account, a person or a computer. |
| **SW-9** | **In a group** that is paired, an allowed question gets only "I cannot answer at the moment.", and nothing is said when it works again, because both would tell others about a person's sign-in. SW-6 counts the line. *Waits for the owner's word, default no reason in a group.* |
| **SW-10** | **Back.** When the route says `ok` again, each private conversation in `sign-in-wait.json` gets the "back" line. Its entry is removed only after the messenger accepted the line, so a crash in between can repeat it once and never loses it. A bridge that may not send first (WeChat, WeCom, KakaoTalk) keeps the entry and puts the line before its next answer. |
| **SW-11** | **No late answers.** A message that came during the wait is dropped, also one that was already queued. This differs from an outage, where the newest waiting message of each thread is answered ([BRIDGES_ON_PRIMARY §5.2](./DREAMFERENCE_RAGON_BRIDGES_ON_PRIMARY.md)). |
| **SW-12** | **Another account took over.** If the computer is then signed in to another account or primary, the entries are removed without the "back" line, and today's text for that case stays. |
| **SW-13** | **The same reason everywhere.** The three codes are rows of ST-42. Admin, `ragon chat status`, `ragon signal status` and the person's own view in the app show state, code and next step from there. The time since when stands only in Admin and in the person's own view, which ask with that person's or an admin's sign-in, never through the bridge's route. |
| **SW-14** | **Languages:** English, Portuguese, Spanish, German, French, Korean and Chinese, all fixed texts in one table that both bridge programs use. The choice, in this order: Korean or Chinese by the script of the message at hand; the language that the messenger sends with the message (Telegram); the node's language; English. The choice is not stored, so the "back" line uses the node's language, else English. |

**Tests.** Each bridge kind runs against its stand-in server, with a clock that the test sets:
- **SW-T1** each of the three codes gives exactly its sentence within one minute, for all seven bridges; a session ended by an older release gives `sign_in_ended`. One person has two sessions, and the update refuses one: only that one gives `sign_in_after_update`, the other its own reason;
- **SW-T2** five messages in one hour, two at the same moment, give one sentence, also with a restart between them; the next hour gives one more;
- **SW-T3** after the sign-in comes one "back" line, no answer to the earlier messages, and a right answer to the next one; a stop before the delivery does not lose the line;
- **SW-T4** two people, one waiting: the other gets answers only. A stranger, a group and a sender without permission learn no reason, and the group gets no "back" line;
- **SW-T5** the message's text is in no file, log or request after the wait;
- **SW-T6** Admin and both status commands show the same code as the sentence;
- **SW-T7** a primary that does not answer, and a 401 on the key, give none of the three sentences;
- **SW-T8** another user's key, an old `last-account.json` after a change of account, and a `device-cookie` get no code; an old row sends nothing after a new pairing; no answer to a bridge holds a time.

The release check runs the update itself in AUTH UC-5, and T1 and T3 for all seven bridges in UC-10. The
nightly run with real messenger accounts runs T1 and T3 for each messenger with all three reasons, each followed by the "back"
line, and keeps one result for each messenger and reason: a 0.9.11.1 home that adoption refuses, an admin reset, a sign-out.

## Self-test

**Status:** specified for 0.9.13 (tracker #6846), nothing built. The hidden account behind it is in [AUTH §13.1](./DREAMFERENCE_AUTH.md#131-the-hidden-test-account). The node's other user paths follow in 0.9.14 (#6848).

**Why it is here.** This spec already holds what all messengers share ("messengers are views of one thing"). The rules below bind every bridge: the six adapters of `ragon chat` (Telegram, Matrix, Discord, WeChat, KakaoTalk, WeCom) and every instance of the Signal bridge ([SIGNAL](./DREAMFERENCE_RAGON_SIGNAL.md)). BRIDGES_ON_PRIMARY only says where a bridge runs, and SIGNAL and TELEGRAM_MOONSHOT each cover one messenger.

**Why it exists.** For a week a bridge answered every question with one fixed error sentence (#5397). The bridge was running, connected and quick, so every state said "on". Only a real question with a checked answer shows this fault.

**The feature in one paragraph.** At its start, after every update and once an hour, each bridge that is switched on asks itself one small sum as the hidden test user `ragon_healthcheck`. The question takes the way of a real message, from the point where the messenger's own transport hands a message over, to the model and back to the point where the answer would be sent. It is never sent to the messenger. An admin can also start the same run by hand. The bridge also notes whether it reaches the messenger's service and whether its links to `ragon web` are accepted. A failure is shown on the node, and the admin gets one message.

### ST-A. What one run does

| Rule | Text |
|---|---|
| **ST-1** | **Inside the node.** The run happens in the running bridge process. There is no second messenger account, and no test message is sent to a messenger. |
| **ST-2** | **Way in.** The run builds the messenger's own message object, as the transport would deliver it, and gives it to the adapter's normal receiving function (table ST-B). From there the running hub (for Signal, the running event loop) handles it with the same functions as a person's message. |
| **ST-3** | **The same requests.** The run opens the ordinary `/ws` of `ragon web` and sends what a paired chat's first message sends, built by the same code and in the same order: the envelope `work/start`, then in `work/send` envelopes `initialize` with its capabilities, `initialized`, `thread/start` with the prompt `chat` and the window tools, `thread/name/set`, `turn/start` (`ragon-rs/chat/src/agent.rs:422`, `hub.rs:2814`, `hub.rs:3184`; Signal: `ragon-rs/signal/src/serve.rs:1395`, `agent.rs:867`). A separate test path or a shorter request is not allowed: it would have stayed green during #5397. The agent server refuses `thread/name/set` for an ephemeral thread ("does not support metadata updates"). Proposed, not built: `ragon web` answers that one request of a run itself and does not pass it on. |
| **ST-4** | **Only the identity differs.** A person's link carries the binding key. The run's link carries a run ticket (AUTH HA-6). `ragon web` accepts it, whichever account it serves. |
| **ST-5** | **What `ragon web` adds** to a ticket's `thread/start`: `ephemeral: true` (the thread is not written to disk), the run's own folder `self-test/<run id>` in the home of the served account, and settings that turn off hooks, MCP servers, apps and memories for this thread, so that a run starts no program of a person. To its `turn/start`: the turn metadata of ST-6. It changes nothing else. In the second form of ST-L the home is empty, so neither `notify` nor an MCP server of a person has to be switched off (in the first form each needs it by name, and a name with a dot cannot be written so); only the launcher's browser is, as `mcp_servers.ragon_browser={command="false",enabled=false}`, since a server that is only disabled is refused. Each setting is given to the program at its start under its full key, such as `features.hooks=false`: a whole table `features` or `mcp_servers` would replace what the launcher sets there. |
| **ST-6** | **To the model.** The turn carries `responsesapiClientMetadata` with `ragon_class: background` (as an automation's turn does, `ragon-rs/automations-runner/src/run.rs:1032`) and `ragon_self_test: <ticket>`. The gate checks the ticket, books the request to the hidden account and removes the ticket before the engine or a log sees it (AUTH HA-9). The prototype of the second form sends the ticket as the `Authorization` header of each model request, from its environment and not in the metadata, with `features.shell_snapshot=false`, because a snapshot writes that environment to a file. To use this, AUTH HA-9 has to take the ticket from that header in place of the agent server's own token; on a node with accounts that is open. Where metadata carries a ticket, the gate removes it in both places: the body and the header `x-codex-turn-metadata`. |
| **ST-7** | **The question** is `What is 40 plus N? Answer with the number only.` N is a random whole number from 10 to 59. The state owner (AUTH HA-2) picks it with the ticket and never picks the N of this bridge's last run again. The right number is not in the question, so an error that repeats the question does not pass. An error that is always the same number does not pass two runs. |
| **ST-8** | **Way out.** The answer goes through the adapter's normal formatting and splitting. The run's adapter is made by the same constructor as the real one, with a capturing client in the place of the network client: it takes the finished request to the messenger, records it for the check and answers "sent". It counts the bytes before it stores them and stops at 4 KiB; more is the failure `too_long`. |
| **ST-9** | **No tools.** The gate reads the model's answer to a ticket request. At the first tool call it ends the answer with the error `self_test_tool` and does not pass the call on, so the agent server never gets it and nothing is executed. The run then failed with `asked_for_a_tool`. To the agent server the gate sends the error code `invalid_prompt`, with `self_test_tool` as its message: that ends the turn after one request. With `self_test_tool` as the code the agent server asks five times more. |
| **ST-10** | **Time limit.** 180 s from `turn/start` to the finished answer; 30 s for each step before it. KakaoTalk keeps its own shorter limit of 150 s. |

### ST-B. Entry and capture for each bridge

"Test identity" is a sender that the transport cannot deliver. The function that takes messages from the network drops any message with that identity, so nobody outside can start a run or speak as the test user (**ST-11**).

| Bridge | Way in | Way out, captured before | Test identity |
|---|---|---|---|
| Telegram | `Poller::handle`, `chat/src/telegram.rs:809` | the Bot API call in `deliver`, `telegram.rs:1354` | user and chat id `0` |
| Discord | `handle` with `MESSAGE_CREATE`, `chat/src/discord.rs:678` | `post`, `discord.rs:1156` | user and channel id `0` |
| Matrix | `handle` with a sync body, `chat/src/matrix.rs:711` | `deliver_checked`, `matrix.rs:932` | user and room under the server name `self-test.invalid` |
| WeChat | `handle`, `chat/src/wechat_ilink.rs:868` | the send call behind the renderer, `wechat_ilink.rs:1215` | `ragon_healthcheck` |
| KakaoTalk | `handle` with a request body, `chat/src/kakao.rs:877` | `post`, `kakao.rs:870` | `ragon_healthcheck` |
| WeCom | `handle`, `chat/src/wecom.rs:809` | the send call behind the renderer, `wecom.rs:1151` | `ragon_healthcheck` |
| Signal, each instance | `on_signal`, `signal/src/serve.rs:1113` | the `send` request made by `send_params`, `serve.rs:1203` | the all-zero account id |

- **ST-12. Pairing.** The receiving function asks who is paired. For the test identity the running test itself answers "paired"; no pairing file, binding or code is written. Outside a run the test identity is not paired.
- **ST-13. The Signal conversation.** The Signal bridge holds one conversation. A run gets its own conversation state and its own link beside it, in the same event loop. It never reads or changes the owner's conversation, queue or status line.
- **ST-14. State in memory only.** The hub keeps the run's thread and turn in memory. It skips the run in `threads.json`, `unfinished.json`, `open-cards.json`, the browser marks, the message log and the group log. The run's thread is never Coordinator, gets no session number and is no view. When Views (#6314) lands, a person's plain message continues Coordinator; the run then sends what the first message after `/new` sends, which is the same `thread/start`.

### ST-C. The two checks beside the question

- **ST-15. The messenger's service is reached.** This is its own field `service`, beside the result of the question and never mixed with it. The bridge makes no extra call. It notes the time of the last exchange that the **messenger's service itself** answered. A listening port, a running helper or a link to a relay is not such an exchange.

| Bridge | An exchange that counts | What it proves | Limit |
|---|---|---|---|
| Telegram, WeChat | a long poll that the service answered without a refusal | the service takes this bot | 5 min |
| Discord | a confirmed heartbeat of the signed-in gateway | the same | 5 min |
| Matrix | an answered sync with the node's own homeserver | the homeserver takes this bot | 5 min |
| WeCom | the accepted subscription, then each frame heard on the long connection after a ping (`ragon-rs/chat/src/wecom.rs:556`). The adapter uses no access token; if one is added, a token answer does not count | the service takes this bot | 5 min |
| Signal | an envelope with the time of Signal's server (`ragon-rs/signal/src/serve.rs:1141`), or a send that Signal's server confirmed. An answer of the local `signal-cli` alone does not count | the service takes this device | 1 h |
| KakaoTalk | a request from Kakao that passed the path secret and the bot id, or an answer that Kakao's callback address accepted | Kakao reached this node | 1 h |

  - `reached`: such an exchange is not older than the limit, and no refusal or lost connection came after it.
  - `not_reached`: the service refused the bridge, the connection is lost, or the bridge's own calls fail for longer than the limit. This is a failure, with its reason and time.
  - `unknown`: nothing good and nothing bad was seen inside the limit, for example a quiet KakaoTalk or Signal. Admin shows "not known, last contact at …". It is not a failure and not "ok".

- **ST-16. The links of paired people.** The question uses the ticket, so it cannot see a refused binding key (`ragon-rs/chat/src/agent.rs:50`, the 403 of a wrong account). A third field `links` therefore holds, for the links that the bridge already uses, how many were accepted, refused and not seen since the bridge started, with the time of the last result. For each of these links it also keeps that link's own last result (accepted, refused or not seen) and its time, for ST-42; this record goes when the pairing is removed. All links that were seen are refused: `links_refused`, a failure. Some are refused: Admin shows the numbers, and the bridge is not called broken. None was seen: `not known`. An ordinary send error of one real answer stays in the bridge's log and changes none of the three fields. No question is asked in a person's name.

- **ST-42. One named state for the link of each bridge,** with an error code and the next step for the person who reads it. It is worked out in one function from the fields `service` and `links`, and stored by the state owner with the time of its last change. Keep the bridge summary, derive each observed pairing's state using that pairing's own last result, and render its code and next step from that record on each applicable surface. The status commands and Admin show the bridge summary. The app and the page show a person only the state of that person's own link. No surface makes its own text. For a pairing's state the rows are the same, and `links_refused` means that this pairing's last result is refused. The first row that fits counts:

| State | Code | When | Next step |
|---|---|---|---|
| off | `off` | the bridge is switched off | Switch it on in Admin, Messengers. |
| paused | `air_gap` | ST-29 | It starts again when the air gap goes off. |
| signed out | `signed_out` | the messenger ended or refused the bridge's sign-in: a bad bot token, a removed device, another connection that took over | An administrator sets up this messenger again. |
| messenger unreachable | `service_not_reached` | `not_reached` for any other reason (ST-15) | Check the node's internet connection. The bridge tries again by itself. |
| waits for a sign-in, after an update | `sign_in_after_update` | SW-1 ([Waiting for a sign-in](#waiting-for-a-sign-in)) | Sign in to Ragon on this computer. |
| waits for a sign-in, after a password reset | `sign_in_after_reset` | SW-1 ([Waiting for a sign-in](#waiting-for-a-sign-in)) | Sign in to Ragon on this computer with the password from your administrator. |
| waits for a sign-in, sign-in ended | `sign_in_ended` | SW-1 ([Waiting for a sign-in](#waiting-for-a-sign-in)) | Sign in to Ragon on this computer. |
| refused by the node | `links_refused` | ST-16: `ragon web` refuses every link that was seen | Pair the phone again. |
| node not reached | `web_not_reached` | `ragon web` does not answer the bridge | An administrator starts Ragon on the node. |
| connecting | `connecting` | the bridge started less than 5 minutes ago and nothing was seen yet | Wait a moment. |
| not known | `unknown` | ST-15 `unknown` | Send a message from the phone, then look again. |
| connected | none | `reached`, and not every link is refused | none |

  The result of the question stays beside it: a bridge can be `connected` and its self-test `failing`, as in #5397. In the app a person sees the state of their own link for each messenger that they are paired with, without the logged error text.

### ST-D. What counts as an answer, and what as a failure

**ST-17. Passed** means all of this: the turn ended as completed; the captured output is one or more messages of the kind "answer" (`Outbound::Message`, for Signal `Action::Reply`); no message of the kind "line from the bridge" (`Notice`) came; and the captured text, after the normal formatting, is exactly the right number in decimal digits, with nothing but white space around it. The right number inside a sentence, a refusal or an error does not pass.

**ST-18. Everything else is a failure or no verdict.** The gate itself writes `person_came`, `asked_for_a_tool`, `model_off`, `benchmark` and `no_local_model` into the run's row at the state owner when it refuses or stops a request. These win over what the bridge reports afterwards, so a run that was stopped for a person is never a `bridge_line` failure and sends no message. The question has one code:

| Code | When | Verdict |
|---|---|---|
| `bridge_line` | the bridge sent one of its own lines, for example "Ragon is not reachable right now", "Could not start the answer", "The answer failed" or "Couldn't open the thread" | failed |
| `wrong_answer` | an answer came that is not exactly the right number. This is also the fixed error sentence that looks like an answer, and a refusal that holds the right number | failed |
| `too_long` | ST-8 | failed |
| `silence` | nothing came inside the time limit | failed |
| `refused` | `ragon web`, the agent server or the gate refused a request of the run | failed |
| `asked_for_a_tool` | ST-9 | failed |
| `not_formatted` | the adapter could not turn the answer into a message | failed |
| `web_not_reached` | `ragon web` did not answer and could not be started | failed |
| `service_not_reached`, `links_refused` | ST-15, ST-16; written in their own fields, so a run can show `silence` and `service_not_reached` at once | failed |
| `person_came` | a person's request arrived during the run and the gate ended the run (ST-22) | no verdict; the run waits again |
| `model_off`, `benchmark`, `no_local_model` | the gate says that no model runs, that a benchmark holds it (SIGNAL §17.3), or that the model is not on this node (ST-27) | no verdict; see ST-23 |
| `ended_early` | the bridge stopped during the run | no verdict |

**ST-19. The reason is logged.** Every failure writes one line to the bridge's log and to the result: time, bridge, code, step (`open`, `thread/start`, `turn/start`, `answer`, `format`) and the error text, with secrets removed and cut at 200 characters. #5397 logged no reason.

**ST-20. Failing since.** At the first failed verdict of any of the three fields the state is `failing`, an incident begins, and Admin, the status commands, the page and the message of ST-38 say so at once. (ST-O, decision 1.) The incident keeps the time of this first failure as `failing since`, through later failures, waiting runs and restarts, until a run passes and no field has failed. One extra run follows 5 minutes after the first failure, once for each incident; then the bridge goes back to its hourly runs.

### ST-E. When it runs

- **ST-21. Times.** At the bridge's start, as soon as its adapters are up; after an update (an update restarts the bridge; when only `ragon web`, the agent server or the gate changed, the bridge sees another release in `/ragon/v1/version` (AUTH §5.1), which it reads with its look every 30 s (ST-22), without waiting for a person's message); then once an hour, at a minute that is fixed for each bridge and different between bridges; and by hand (ST-40).
- **ST-40. By hand.** `ragon chat self-test <messenger>` (also `signal` or `signal:<instance>`) and the button "Run now" on Admin's messengers page are one catalogue action, `chat.self-test`, beside `chat.status` (`desktop/ui/src/admin/generated/routes.ts:147`). It needs a signed-in admin on the primary; on a node without accounts, the node's owner. Admin checks the admin and then runs the same `ragon chat` command, as it does for the group commands (`dreamference/admin/runner.py:598`). The command asks the state owner with `POST /ragon/v1/self-test/requests` (AUTH, table after HA-10), which writes a due run for one switched-on bridge and answers with the run id, or with the id of the run that already waits or runs. The running bridge then does the ordinary run of ST-1 to ST-10 with its own ticket; the admin gets no ticket. People first, the air gap and one run at a time hold as for every run. It adds a run and never replaces or delays an hourly one. The command waits for the result and prints it; when the run has to wait, it prints the reason and the run id and ends.
- **ST-22. People first.** A "person's request" is a model request that is running or waiting, has no self-test ticket and is not of the class `background` (`dreamference/node/group_endpoint/door_request.py:116`). Night Shift, automations and other background work do not hold a run back. The bridge looks every 30 s and asks for a ticket when the gate has served no person's request for 10 s; the gate's status on loopback says yes or no and names nobody. That look is only a hint. The decision is made when the model request arrives: under the lock that also places people's requests, the gate admits it only when no person's request runs or waits. Otherwise it answers `409 person_first`, nothing starts, and the run waits again. When a person's request comes later, it is placed as if the run did not exist, and the gate stops the run's request before the next piece of its answer. The run ends as `person_came`.
- **ST-23. When it cannot run.** It waits, and the state says since when and why: `waiting: the model serves people`, `waiting: a benchmark holds the model`, `waiting: the model server is off`, `waiting: no model on this node`. None of these is a failure of the bridge and none sends a message. After 24 h without a finished run the state is `not tested`, and Admin and the node's health show it as a warning; nobody gets a message, because nothing is known to be broken. The next finished run ends this state.
- **ST-24. A bridge that is switched off** is not tested and has no state but "off", also by hand: the command and the button answer "Telegram is switched off." and write no due run. Switching it on starts a run.
- **ST-25. No off switch.** There is no setting, flag, environment variable, command, button or REST call that stops, skips or delays self-tests. ST-40 only adds a run. An unknown setting of such a name changes nothing.
- **ST-26. Several bridges, two processes.** One run at a time on a node. The state owner keeps at most one due run for each bridge, with one id. Every cause (start, update, hour, by hand, the extra run of ST-20) that comes while a run waits or runs joins it and gets its id. The hourly run's key is the bridge and the hour, so two processes make one. Persist the update event key with its run ID and return that ID to a second observer of the same update even after completion. The key is the bridge and the new release; the state owner keeps it for each bridge until it sees an update to another release, also an older one, so a later change back makes a run again. The process that runs holds a lease, renews it every 30 s, and loses it after 90 s without renewal. Only a lost lease can be taken over; a second process that starts, for example during an update, does not touch a live run.
- **ST-27. Nodes.** A single node and a primary run it. A secondary runs no bridge (BRIDGES_ON_PRIMARY §2), so it runs no self-test, and its status says "Messenger bridges and their self-tests run on the primary." **The question stays on the node of the bridge.** The gate gives a ticket request only to the model server of its own node: not to another node, a cloud provider or a second choice after a failure. This holds for every model request of the run, also a side request. When this node has no model, the run waits with `no_local_model`.
- **ST-28. A node without accounts** uses the same ticket, the same limits of rights (AUTH HA-9, HA-10) and the same counting. The gate is the state owner there (AUTH HA-2), and the bridge proves itself as in AUTH HA-6. A Signal bridge that has only the old device cookie on a node **with** accounts proves itself in the same way, so it is tested like every other bridge that is switched on.
- **ST-29. Air gap.** At `/airgapped on`, Telegram, Discord, WeChat, KakaoTalk and WeCom are paused and answer nobody. Their state is `paused by the air gap`; they are not tested and nothing is called broken. Matrix is tested as always. Signal follows its own air-gap rule (SIGNAL §11): paused there means paused here. When the air gap goes off, the bridge runs a test.

### ST-F. What is stored, and what is removed

- **ST-30. Stored,** in `self-test/self-test.sqlite3` of the state owner (AUTH HA-2):
  - one row for each run: id, bridge, cause (start, update, hourly, by hand, extra run), start, end, the three fields with code and time, step, error text, number of model requests and tokens. No question, no answer. Rows go after 30 days, and above 10,000 rows the oldest go first;
  - for each bridge, the event key of its last update and the run id of it (ST-26);
  - one row for each link that a bridge uses: its last result and time (ST-16), removed with the pairing;
  - one row for each incident: bridge, failing since, last failure, end, and the state of its message (ST-38). The last 200 of each bridge stay;
  - one row for each day with the numbers of runs, requests and tokens, kept 400 days like the usage counts (`dreamference/accounts/usage.py:40`), for the line in Admin.

  The old rows are removed once an hour while the owner runs, not only at its start. One failed run writes one log line; the bridge's log keeps its own size limit.
- **ST-31. Removed at the end of every run,** passed or not: the thread (closing the link ends it, because it was never on disk), the run's folder `self-test/<run id>`, the ticket, the captured messages.
- **ST-32. After a crash.** `ragon web` writes the run id to the run's row before it makes the folder. At its start and every hour it removes the folders whose run id is in the table, whose run has ended or lost its lease, and which are real folders directly inside `self-test/` of the served home. It follows no link and searches by no name pattern; a folder that no run owns is left alone. The state owner ends a run with a lost lease as `ended_early`. A ticket ends by itself after 15 minutes. The folders and databases that a normal thread touches are the ones in `dreamference/accounts/accounts_thread_move.py:42-84`; the crash test looks into each of them and finds nothing.

### ST-G. How the state is shown

| Rule | Place | What it shows |
|---|---|---|
| **ST-33** | Admin, Overview | a problem line while a bridge is `failing`, a warning while it is `not tested` (`dreamference/admin/runner.py:2754`, `desktop/ui/src/admin/pages/dashboard/dashboardModel.ts:311`) |
| **ST-34** | Admin, Integrations, Messengers (`desktop/ui/src/admin/navigation.ts:9`) | for each bridge: ok or failing since, time and cause of the last run and time of the last good run, the code in words, the logged error text, the fields `service` and `links`, each with its own time, and the state of the link with code and next step (ST-42). Below it: "This tests the node's own way to an answer. It does not test pairing, groups or the last step to the phone." The button "Run now". No button to switch it off |
| **ST-35** | `ragon chat status`, `ragon signal status` | one line for each bridge, for example `Telegram self-test: failing since 13:05, last run 14:05 (the agent server refused thread/start: …); last good at 12:05; link: connected`. When the link has a code, the next step follows |
| **ST-36** | node health | one item for each bridge in the node monitor (`ragon-rs/node-monitor/src/lib.rs:162`), with failing since and the reason. `ragon-admin monitor status`, the desktop app's status button (`desktop/electron/src/monitor.ts:35`) and the primary's health view read it from there and show the reason to an admin. States are those of NODE_HEALTH N10 |
| **ST-37** | the page and the desktop app, for people who use the broken bridge | the line below, only for an account that is paired with that messenger. The app's settings show these people the state of the link (ST-42) |
| **ST-38** | a message to the admin | see below |

**ST-37, the line** comes with `failing` (ST-20). When the question failed: "Telegram cannot answer at the moment. You can ask here instead. Your administrator can see the reason." When only the service or the links failed: "This node has a problem with its connection to Telegram." and the same last two sentences. An admin sees "Open Admin to see the reason." in the place of the last sentence. It goes away when the incident ends. It names no error, no account and no other person.

**ST-38, the message:** "The self-test of the Telegram bridge failed on this node. Open Admin to see the reason." It is true for each of the three fields.

- **To whom.** Each admin who has a paired private chat on a bridge that can carry it; on a node without accounts, the owner's paired private chats. Never a group. Each admin gets it once, on one bridge.
- **On which bridge.** A bridge can carry it when it is switched on, may send first (`pushable`, `ragon-rs/chat/src/hub.rs:242`; so never WeChat, WeCom or KakaoTalk), is not paused by the air gap, its `service` is not `not_reached`, and the primary confirms the admin's binding at that moment (`hub.rs:1611`). A failed question does not matter: a fixed text needs no model, and a fault like #5397 breaks the question on every bridge at once. The order is: bridges whose last run passed, then the others, the broken one last; inside each group Matrix, Signal, Discord, Telegram.
- **It is a fixed text.** The error text is not in it, because a messenger's server may read it.
- **One message for one incident, at once.** The incident begins and ends as in ST-20. At first failure, claim and attempt the fixed notice immediately on an eligible bridge. Runs that wait or run at that moment are not waited for. Bridges whose incidents have begun and are not yet told at the moment of the claim are named in the same message: "The self-tests of the Telegram and Signal bridges failed on this node. …" Later failures of the same incident send nothing. A new incident, after a passed run, sends its own message.
- **What is stored.** The incident holds for each admin the bridge that was tried, a message id and one state. `due`: not sent yet. `sending`: written before the send, so two bridges cannot both send. `delivered`: the messenger's service confirmed it. `refused`: a clear refusal, and the next bridge of the order is tried. `unknown`: the bridge stopped, or no answer came. (ST-O, decision 3.) After ambiguous delivery on any bridge, persist unknown, show it in Admin and make no further send for that recipient and incident. Admin says "It is not known whether the message arrived." This holds for Matrix too.
- **No bridge can carry it.** It stays `due`, and ST-33 to ST-37 show the failure. When a bridge can carry it later and the incident is still open, it is sent then, also by the bridge that failed. When the incident ends first, it is dropped.
- This message goes to one chat, and not to every paired messenger and into Coordinator as other node alerts do (Views, "What gets delivered"): the owner asked for one message.
- Today a stored notice for admins exists (`ragon-node-monitor notice-add`, `ragon-rs/node-monitor/src/main.rs:303`, read at `/api/monitor/notices`), but no bridge reads it (#6898). Reading it is part of this work (piece 6).

**ST-39. Nothing leaves the node.** The question, the answer, the state and the error text stay on the node. The bridge makes no extra call to a messenger's service. The model that answers is on the same node (ST-27). Runs are left out of telemetry export, device sync and phone notifications; there is no telemetry about them, ever. There is one exception, which the owner asked for: the fixed text of ST-38, which passes the servers of the messenger that carries it. (ST-O, decision 2.) It says which messenger failed and nothing else, and no model request belongs to this exception. On an air-gapped node only Matrix can carry it.

### ST-H. Every place that lists or counts threads

An ephemeral thread is not on disk, so places that read the disk or the thread database cannot see it. While it runs, it is loaded in the agent server, and several programs ask that server directly over its own socket. **The agent server itself therefore hides it (ST-41):** for a thread in a folder `self-test/<run id>` of its home, `thread/loaded/list`, `thread/list` and `thread/read` answer as if it did not exist, and its events go only to the connection that started it. This is one new file in `codex-patches/`. It works before anybody counts, passes on or remembers a list. The other rows below stay as a second guard. "New" means that code must change. Each test looks twice: while a run is held open at the stand-in model, and after its end. Each has a person's thread beside it that must be seen. All tests are in `ragon-rs/web/tests/selftest_hidden.rs` unless a file is named.

| Place | file:line | How the run stays out | Test |
|---|---|---|---|
| `ragon threads`, resume list, `ragon resume` | `ragon-rs/src/threads.rs:72` | not on disk | `no_rollout_and_no_row_after_a_run` |
| Thread list and search of page and desktop app | `desktop/ui/src/App.tsx:1118`, `:1613`; archived `:3017` | not on disk | `thread_list_and_search_do_not_name_the_run` |
| Phone page, recent threads | `ragon-rs/web/static/phone.js:682`, `web/src/phone_hosts.rs:143` | not on disk | the same |
| List over several nodes | `dreamference/vllm_server/model_gate_router.py:1650` | not on disk | `tests/test_self_test_hidden.py::test_the_merged_thread_list_does_not_name_the_run` |
| **ST-41:** every reader of the agent server's own socket | the answers of `thread/loaded/list`, `thread/list`, `thread/read`, and thread events | new: the patch above | `no_other_connection_sees_a_loaded_run` |
| Loaded threads counted before an update | `ragon-rs/src/daemon_update.rs:221` | ST-41; a run does not hold an update back | `an_update_does_not_count_a_run` |
| Loaded threads read by `ragon web`, phone notifications and live sync | `ragon-rs/web/src/relay.rs:294`, `web/src/phone_push.rs:432`, `ragon-rs/sync/src/live.rs:383` | ST-41 | `no_loaded_list_names_the_run` (one case each) |
| Loaded ids over several nodes, and the remembered pages of a node that is not there | `dreamference/vllm_server/model_gate_router.py:107`, `:454`, `model_gate_pause.py:111` | ST-41; so a remembered page never held it | `tests/test_self_test_hidden.py::test_a_remembered_page_does_not_name_the_run` (the node goes away during the run) |
| Projects over SSH: list of chats, page by page | `desktop/ui/src/SshProjectDialog.tsx:192` | ST-41 | `desktop/ui/src/selftestHidden.test.tsx::the_ssh_dialog_does_not_offer_the_run` |
| Child threads of a chat | `desktop/ui/src/App.tsx:1531` | ST-41; a run starts no child (ST-9) | `desktop/ui/src/selftestHidden.test.tsx::no_child_list_names_the_run` |
| Live events to other tabs and apps | `ragon-rs/web/src/relay.rs:1518` | new: events of a self-test thread go only to the link that owns it | `other_links_get_no_event_of_a_run` |
| Desktop app on the agent server's own socket: sidebar, pet, status changes | `desktop/ui/src/store.ts:328`, `threads.ts:18`, `desktop/electron/src/pet.ts:86` | new: one filter at the point where the app receives events; it drops ephemeral threads in the folder `self-test/` | `desktop/electron/src/selftest-filter.test.ts::a_self_test_thread_reaches_no_view` |
| Bell, activity, notices, quick window, summaries, same-folder check | `attention.ts:25`, `ActivityView.tsx:104`, `notices.ts:69`, `quick.ts:146`, `summaries.ts:75`, `checkouts.ts:22` | they drop ephemeral threads today, and get none after the filter | the same test, one case each |
| Phone notifications | `ragon-rs/web/src/phone_push.rs:362` | drops ephemeral threads today | `no_phone_notification_for_a_run` |
| Device sync, live sync, sync notices | `ragon-rs/sync/src/scan.rs:66`, `live.rs:89`, `desktop/electron/src/sync-host.ts:573` | not on disk; live part drops ephemeral threads | `ragon-rs/sync/tests/selftest.rs::a_run_is_not_synced` |
| Ask files and folders | `ragon-rs/web/src/server.rs:2496`, `ask.rs:44` | a run makes nothing in `ask/`; its folder is `self-test/<run id>` | `ask_files_do_not_list_a_run` |
| Mark "a session is running" for Night Shift, and the count of running turns | `ragon-rs/web/src/server.rs:1046`, `relay.rs:211` | new: a self-test link is not counted, so a run does not stop Night Shift | `a_run_does_not_pause_night_shift` |
| `/threads`, `/use` in the chats, shared session list (Views) | `ragon-rs/chat/src/hub.rs:2528`, `store.rs:692`; `ragon-rs/signal/src/bridge.rs:1958`, `state.rs:178` | ST-13, ST-14 | `ragon-rs/chat/tests/selftest.rs::no_chat_list_names_the_run`, `ragon-rs/signal/tests/selftest.rs::the_owners_conversation_is_unchanged` |
| Message log and group log in Admin | `ragon-rs/chat/src/hub.rs:1852`, `grouplog.rs:136`, `web/src/admin/messages.rs:168` | ST-14 | `ragon-rs/chat/tests/selftest.rs::the_message_log_has_no_line_of_a_run` |
| Traces in Admin and telemetry export | `ragon-rs/web/src/relay.rs:1616`, `chat/src/agent.rs:341`, `log/src/telemetry/turns.rs:202`, `telemetry-export/src/export.rs:195`, `dreamference/vllm_server/model_gate_trace.py:85` | new: no trace is begun for a run | `ragon-rs/chat/tests/selftest.rs::a_run_leaves_no_trace`, `tests/test_self_test_hidden.py::test_the_gate_begins_no_trace_for_a_ticket` |
| Memories made from old threads | `ragon-rs/src/memories.rs:57` | not on disk | `no_rollout_and_no_row_after_a_run` |
| Insights in the desktop app | `desktop/electron/src/insights.ts:97` | reads the disk | the same |
| A paired device that only watches | `ragon-rs/web/src/relay.rs:1180` | not on disk; ST-41 | `a_watching_device_does_not_see_a_run` |
| Remote sessions, projects over SSH | `desktop/electron/src/remote-sessions.ts:322`, `ssh-project.ts:169` | they ask the agent server of the other node: not on disk | `thread_list_and_search_do_not_name_the_run` |
| Snapshot before an update | `ragon-rs/update-rollback/src/stores.rs` | copies the databases of the home, where a run writes nothing | `no_rollout_and_no_row_after_a_run` |
| Export of one person's data, erasing an account | `dreamference/accounts/lifecycle.py:348`, `:407` | reads the person's home: not on disk | `tests/test_self_test_hidden.py::test_a_personal_export_has_nothing_of_a_run` |
| Storage page, backup of private folders, copy at an account move | `dreamference/admin/local_reads.py:665`, `backup_folders.py:64`, `accounts_thread_move.py:155` | not on disk; new: the backup skips the folder `self-test/`, for a backup during a run | `tests/test_self_test_hidden.py::test_a_backup_during_a_run_has_no_self_test_folder` |
| Night report over old sessions | `dreamference/night_shift/night_shift_compaction_audit.py:125` | not on disk | `no_rollout_and_no_row_after_a_run` |
| Request logs and counts for each account | see AUTH HA-9 and its table | booked to self-tests | see AUTH |
| Speed and load of the engine: node health, charts, `requests served` | `ragon-rs/node-monitor/src/metrics.rs:118`, `dreamference/admin/runner.py:2905`, `dreamference/vllm_server/vllm_server_manager.py:115` | **included on purpose.** They show the work of the machine, not of people, and name nobody. At most a few short requests an hour | `tests/test_self_test_hidden.py::test_engine_totals_name_no_account` |

**Not read for this list:** the inside of the agent server beyond the start of an ephemeral thread; the bodies of the export of a person's data; the desktop app's remote control of a phone; IDE extensions; Forgejo's and Matrix's own user tables. `test_nothing_is_left_or_seen` of the release test searches the whole node during and after the runs, so a forgotten place turns it red.

### ST-I. Limits that must not stop or slow a run

| Limit | file:line | Rule for a run | Test (`tests/test_self_test_limits.py`) |
|---|---|---|---|
| Sessions at the same time for one user | `dreamference/node/group_endpoint/placement.py:298`, `:461` | not counted, not refused | `test_a_ticket_passes_the_session_limit` |
| User, group and shared budgets, slow lane, hard stop | USAGE_LIMITS §5, `dreamference/vllm_server/model_gate_usage_policy.py:113` | not charged, not slowed, not stopped | `test_a_ticket_is_outside_every_budget` |
| The limit of an account in `ragon web` | `ragon-rs/web/src/relay.rs:211`, `limits.rs:141` | not counted | `ragon-rs/web/tests/selftest_ticket.rs::a_run_takes_no_slot_of_an_account` |
| Sessions kept free for people by automations | `ragon-rs/automations-sched/src/engine.rs:977` | a run takes none of the two and does not stop an automation | `test_a_run_takes_no_seat_of_people` |
| Limits of the bridge: answers for strangers, groups, queue, time | `ragon-rs/chat/src/limits.rs`, `hub.rs:829` | own counters in ST-10; takes no place in a queue | `ragon-rs/chat/tests/selftest.rs::a_run_takes_no_place_in_a_queue` |
| Sign-in locks | `dreamference/accounts/accounts_limiter.py:181` | no sign-in happens | `test_a_run_never_touches_the_sign_in_locks` |

### ST-J. What the self-test does not show

- That a real message reaches the node: the messenger, the phone and the pairing are outside. ST-15 and ST-16 cover the parts that the node can see. The live test with real accounts stays (tracker #6832, #6836).
- Faults of one person's account, pairing, model choice, repository or air-gapped thread; photos, voice, files, approvals, groups and long answers.
- The last step to the phone: the answer is captured and not sent.
- A fault that shows only in a thread that is written to disk, or only when an existing thread is opened again (`thread/resume`). That is the normal way of Coordinator, so the bound round trip in the release needs its own case for it (tracker #6832).

### ST-K. Tests by rule

`C` = `ragon-rs/chat/tests/selftest.rs`, `S` = `ragon-rs/signal/tests/selftest.rs`, `W` = `ragon-rs/web/tests/selftest_ticket.rs`, `P` = `tests/test_self_test_state.py`, `G` = `tests/test_self_test_gate.py`. For each filter, limit and trigger the writer also takes the rule out once, sees its test fail, and puts the output in the report of the piece. A test that stays green without its rule is not accepted.

| Rule | Test |
|---|---|
| ST-1, ST-8 | `C::no_request_reaches_the_messenger_during_a_run` (one case for each adapter), `S::nothing_is_sent_to_signal` |
| ST-2, ST-11 | `C::the_question_enters_by_the_receiving_function`, `C::a_network_message_with_the_test_identity_is_dropped`, `S::the_zero_account_from_the_network_is_dropped` |
| ST-3 | `C::a_run_sends_what_a_first_message_sends`, `S::a_run_sends_what_a_first_message_sends`: record a real paired message and a run at the socket and compare envelope by envelope, from `work/start` on. They must fail when `experimentalApi` is taken out of either one |
| ST-4, ST-5, ST-6 | `W::a_ticket_opens_the_ordinary_socket`, `W::only_the_named_additions_are_made`, `W::a_run_starts_no_hook_and_no_mcp_server` (both would write a file) |
| ST-7, ST-17 | `C::exactly_the_right_number_passes`, `C::a_refusal_with_the_right_number_fails`, `C::an_error_that_repeats_the_question_fails`, `C::one_fixed_number_does_not_pass_two_runs` |
| ST-8 | `C::too_much_output_is_cut_before_it_is_stored` |
| ST-9 | `G::test_a_tool_call_never_reaches_the_agent_server` (each kind of tool; the tool would write a file), `C::a_tool_request_fails_the_run` |
| ST-10 | `C::silence_fails_at_the_time_limit` |
| ST-12, ST-14 | `C::no_file_of_the_bridge_changes_in_a_run` (compares the whole folder before and after) |
| ST-13 | `S::the_owners_conversation_is_unchanged`: the owner asks during a run and gets the next answer as without it |
| ST-15 | `C::a_listener_without_contact_is_never_reached` (KakaoTalk with a relay link only; a stopped service behind a running helper), `S::a_local_helper_alone_is_unknown`, `C::a_quiet_callback_service_is_unknown`, `C::a_wecom_connection_that_goes_silent_is_not_reached`, `C::the_check_makes_no_call_of_its_own`, `S::a_refused_device_is_not_reached` |
| ST-16 | `C::all_links_refused_is_a_failure`, `C::one_refused_link_is_a_number_only`, `C::no_seen_link_is_not_known`, `C::a_send_error_changes_no_field` |
| ST-42 | `P::test_each_link_state_has_a_code_and_a_next_step` (one case for each row), `C::a_removed_sign_in_is_signed_out_and_not_unreachable`, `W::an_accepted_and_a_refused_pairing_each_see_only_their_own_link` (both at the same time), `P::test_status_command_admin_and_app_show_the_same_state` |
| ST-18 | `C::each_result_code` (one case for each row), `P::test_the_gates_reason_wins_and_a_person_during_a_run_tells_nobody`, `C::a_fixed_error_sentence_fails_as_answer_and_as_bridge_line`, `C::question_and_service_fail_side_by_side` |
| ST-19 | `C::a_refused_thread_start_logs_its_reason` |
| ST-20 | `P::test_the_first_failure_is_shown_and_told_at_once`, `P::test_failing_since_stays_the_first_failure` (later failures, a waiting run, a restart; read in Admin, both status commands and node health), `P::test_one_extra_run_for_one_incident` |
| ST-21 | `C::start_new_web_version_and_hour_each_cause_one_run`, `C::a_new_version_is_seen_without_a_message` |
| ST-40 | `C::the_command_runs_a_real_bridge_once`, `desktop/ui/src/admin/pages/messengers/selftest.test.tsx::run_now_shows_the_run_of_the_bridge`, `P::test_the_button_and_the_command_join_a_waiting_run`, `P::test_a_run_by_hand_waits_for_people_and_the_air_gap`, `P::test_only_an_admin_may_ask`, `P::test_a_run_by_hand_does_not_move_the_hourly_one` |
| ST-22 | `tests/test_self_test_room.py::test_a_person_holds_a_run_back_and_background_work_does_not`, `::test_a_person_between_the_look_and_the_request_wins`, `::test_a_person_during_a_run_is_served_as_without_it`, `C::a_run_waits_and_then_runs` |
| ST-23 | `P::test_waiting_is_never_failing`, `P::test_a_day_without_a_run_is_not_tested_and_ends_with_the_next_run` |
| ST-24, ST-25 | `C::a_bridge_that_is_off_is_not_tested` (by the hour, by the command and by the button), `C::no_setting_or_variable_stops_a_run`, `P::test_admin_has_no_action_that_stops_self_tests` |
| ST-26 | `P::test_two_processes_make_one_run`, `P::test_two_bridges_run_one_after_the_other`, `P::test_start_update_hour_and_hand_at_once_make_one_run`, `P::test_a_second_process_leaves_a_live_run_alone`, `P::test_only_a_lost_lease_is_taken_over`, `P::test_a_late_second_observer_of_an_update_gets_the_same_run` (after the run ended; a change back to an older release makes a new run) |
| ST-27 | `C::a_secondary_runs_none_and_says_so`, `G::test_a_ticket_stays_on_its_node` (a pool with only another node, a cloud provider, a failure of the own model, a side request) |
| ST-28 | `C::a_node_without_accounts_runs_with_a_ticket`, `S::a_cookie_only_bridge_on_a_node_with_accounts_is_tested` |
| ST-29 | `C::the_air_gap_pauses_only_messengers_off_the_node`, `S::the_air_gap_pauses_the_run`, `G::test_the_air_gap_changes_nothing_for_the_local_model` |
| ST-30, ST-31 | `P::test_a_row_has_no_question_and_no_answer`, `P::test_rows_stay_bounded_while_the_owner_runs` (ten thousand failures without a restart), `P::test_a_year_of_day_rows_adds_up`, `W::the_folder_goes_with_the_link` |
| ST-32 | `W::a_killed_run_leaves_nothing_after_the_next_start`, `W::the_cleaning_leaves_other_folders_and_links_alone` (a person's folder `selftest-notes`, a link out of `self-test/`), `C::a_killed_bridge_ends_its_run_as_ended_early` |
| ST-33, ST-34 | `P::test_the_overview_shows_failing_and_not_tested`, `desktop/ui/src/admin/pages/messengers/selftest.test.tsx::shows_since_reason_three_fields_and_no_switch` |
| ST-35 | `C::the_status_line_of_each_state`, `S::the_status_line_of_each_state` |
| ST-36 | `ragon-rs/node-monitor/tests/selftest_item.rs::one_item_for_each_bridge`, `desktop/electron/src/monitor.test.ts::a_failing_bridge_shows_its_reason_and_since` |
| ST-37 | `W::only_people_of_the_broken_bridge_see_the_line`, `W::the_line_for_a_lost_service_says_only_that` |
| ST-38 | `C::the_admin_is_told_once_on_a_bridge_that_works`, `C::two_bridges_do_not_both_tell`, `C::a_clear_refusal_goes_to_the_next_bridge`, `C::a_stop_before_or_after_the_send_never_makes_two_messages`, `C::an_unknown_delivery_is_shown_and_not_repeated`, `C::the_first_attempt_does_not_wait_for_another_run` (the time of the attempt, while another run waits), `C::a_lost_matrix_acknowledgement_makes_one_transport_attempt` (counts the sends at the stand-in), `C::a_messenger_that_cannot_send_first_is_never_chosen`, `C::the_only_bridge_tells_when_it_is_back`, `C::a_new_incident_after_a_pass_tells_again`, `S::the_admin_is_told_on_signal` |
| ST-39 | `tests/test_bridge_self_test_release.py::test_nothing_leaves_the_node` |
| ST-41 | the first rows of ST-H |

**The blocking release test:** `tests/test_bridge_self_test_release.py`, in the release build beside `tests/test_messenger_round_trip.py`. It uses the **unchanged programs of the release**: `ragon`, `ragon web`, the agent server, the gate, the accounts service with an admin, a second person and paired chats. Only the model and the messenger's server are stand-ins. There is one for each of the seven: Telegram's Bot API, Discord's API with its gateway, Matrix, WeChat's iLink, WeCom's long connection, Kakao's request and callback address, and the stand-in `signal-cli`.

- **Addresses.** The programs get no test setting for an address. The test runs them in a network and file namespace of its own, where the messengers' real names lead to the stand-ins and the system's certificate store has the test's certificate authority; the clients read that store (`ragon-rs/chat/Cargo.toml:34`, `:42`).
- **Time.** The programs get no test clock, because a clock that can be set could delay a run (ST-25). The release test uses only runs at the start and by hand, and waits for a real time limit only in the case of silence. In test 4 the stand-ins refuse or close the connection, which ST-15 counts at once. The hour, the 5 minutes, the 24 hours and the 30 days are tested in ST-K, where the clock is an argument of the function under test.
- A skipped case is a red case.

1. `test_a_healthy_bridge_passes_at_its_start_and_by_hand` (all seven; each running bridge is asked once by the command and once through Admin's own route of the button).
2. `test_a_refused_thread_start_is_seen`: `ragon web` is reached through a small proxy that drops `experimentalApi`, the fault of #5397. This breaks every bridge. Telegram and Matrix start and fail at the first run; the admin gets one message for each incident and none twice; the logs have the reason; Admin, the status command and node health show `failing since` and the reason, also after a restart; the paired person sees the line on the page. A second case breaks only Telegram, by a stand-in model that answers its question wrongly: the message comes on Matrix and names Telegram alone.
3. `test_a_fixed_error_sentence_is_seen`: the stand-in model gives one sentence to every question. A second case gives a refusal that holds the right number, a third gives nothing.
4. `test_a_stopped_messenger_server_is_seen`: `service_not_reached`, while the question still passes; then both fail at once and both are shown.
5. `test_nothing_is_left_or_seen`. An ordinary person's page, desktop connection, chat and command line watch **while a run is held open** and after it; then the same after a failed run, a killed bridge and a killed `ragon web`. None sees the name, the hidden id or the thread. Then every file and database of the node is searched. The name, the id and the run ids may be only in the private stores, `self-test/self-test.sqlite3` and the bridge's own log, and in program files and docs. The public results are only the states of ST-33 to ST-37 and the line `self-tests` in Admin. The test holds this list by name; a hit anywhere else is red.
6. `test_nothing_leaves_the_node`: all connections out of the namespace are recorded, those of the gate too, and compared by address, kind of call and content with the same time without a self-test. No model request leaves. No test question and no answer is in any call. Only the text of ST-38 is new.

### ST-L. Pieces of work, in order

S is up to 200 changed lines, M up to 600, L more. Each piece lands with its tests.

| # | Piece | Size | Files | Needs |
|---|---|---|---|---|
| 0 | The proofs below, and the isolated form of them when one fails. No dependent piece (every other piece) lands before piece 0 passes | S (M with the isolated form) | tests; the isolated-server prototype when needed | none |
| 1a | Readers that know both names: stores that go by the user name accept the renamed person by user id (AUTH, table of HA-16, steps 2 to 7) | M | `dreamference/accounts/groups.py`, `usage_budgets.py`, `ragon-rs/web/src/server.rs`, `project_folders.rs`, `chat/src/bindings.rs`, `hub.rs`, `signal/src/state.rs` | none |
| 1 | Reserved name, hidden account, the state owner with runs, results, incidents, leases and link states (ST-20, ST-26, ST-30, ST-42), its file, tickets, renaming of an existing person (AUTH HA-1 to HA-8, HA-11 to HA-20) | L | `dreamference/accounts/self_test_account.py` (new), `self_test_state.py` (new, used by the accounts service and the gate), `account_rename.py` (new), `accounts_store.py`, `accounts_oauth.py`, `accounts_service.py`, `lifecycle.py`, `accounts_enterprise_links.py`, `dreamference/admin/backups.py` | 0, 1a |
| 2 | Gate: check of the ticket, booking, limits, own node only, people first, no tool call, state owner without accounts | M | `dreamference/vllm_server/model_gate_service.py`, `model_gate_trace.py`, `dreamference/node/group_endpoint/door_request.py`, `placement.py`, `front_door.py` | 1 |
| 3 | `ragon web`: ticket at the socket, allowed requests, additions, event filter, clean-up; the agent server hides the thread (ST-41) | M | `ragon-rs/web/src/server.rs`, `web_login.rs`, `relay.rs`, `policy.rs`, `web/policy.json`, one new file in `codex-patches/`, `desktop/electron/src` (one filter) | 1 |
| 4 | Shared run logic and the six adapters | L | `ragon-rs/chat/src/selftest.rs` (new), `hub.rs`, `agent.rs`, `cli.rs`, the adapters of ST-B | 2, 3 |
| 5 | Signal | M | `ragon-rs/signal/src/selftest.rs` (new), `serve.rs`, `cli.rs` | 4 |
| 6 | States and messages: status commands, the command and button of ST-40, node monitor, Admin, usage line, the line for people, reading admin notices in both bridges | L | `ragon-rs/node-monitor/src/lib.rs`, `ragon-rs/web/src/server.rs`, `chat/src/hub.rs`, `signal/src/serve.rs`, `dreamference/admin/runner.py`, `catalogue.py`, `accounts.py`, `desktop/ui/src` | 4, 5 |
| 7 | Release test and its place in the release build | M | `tests/test_bridge_self_test_release.py` (new), `.github/workflows/release-build.yml` | 1 to 6 |
| 8 | User docs (ST-M) and one line in SIGNAL, USAGE_LIMITS §4.2 and ENTERPRISE_AUTH §11.4 that points here | S | `docs/apps/messengers/overview.md`, the three specs | 6 |

**Piece 0, the proofs.** The design rests on four facts about the built agent server and gate. Each is one test; for the third fact a small stand-in gate is enough:

1. **Every** model request between `thread/start` and the end of the turn carries the turn's metadata, also a request that warms up the model (`tests/test_self_test_gate.py::test_every_request_of_a_run_carries_the_ticket`).
2. An ephemeral thread leaves nothing on disk and in no thread database, during the run and after it (`no_rollout_and_no_row_after_a_run`).
3. A tool call that the gate takes out is never executed (`test_a_tool_call_never_reaches_the_agent_server`).
4. The settings of one `thread/start` can turn off hooks, MCP servers, apps and memories for that thread, and nothing of them starts (`a_run_starts_no_hook_and_no_mcp_server`).

Piece 0 passes when either the shared-server configuration proves all four properties or the isolated-server prototype proves their equivalents; record which configuration passed before any dependent piece lands. The record is one sentence here in ST-L. If one of the four is false, the writer reports it, builds the isolated-server prototype inside piece 0, and pieces 2 and 3 are built in the second form: `ragon web` starts a separate agent server for the run, the same program with the same protocol, with an empty private home `self-test/<run id>`, no tools, and the ticket as its only credential at the gate. Every request of that program is then the run's, its files go with its folder, and no other program is connected to it. The thread is never written into a person's home and deleted later. **Record:** the second form holds all four facts for a node without accounts, on Linux (`tests/test_self_test_gate.py`, prototype `tests/self_test_server.py`); for a node with accounts the start with a ticket is not shown yet, so piece 0 is still open there.

### ST-M. Text for the user docs

For `docs/apps/messengers/overview.md`:

> **The node tests its messengers**
>
> Every messenger that is switched on tests itself: when it starts, after an update and once an hour. An administrator can also start a test with `ragon chat self-test telegram` or with "Run now" in Admin. The node asks itself a small sum, such as "What is 40 plus 23?", and checks the answer. It waits while the model works for a person.
>
> The question is asked by a built-in user, `ragon_healthcheck`. Nobody can sign in as this user or use it, and you do not see it in lists. The name is reserved. The test cannot be switched off, but a messenger that is switched off is not tested.
>
> The question, the answer and the result stay on your node, and only a model on this same node answers. If the model runs only on another node, Admin shows "not tested". The test counts for nobody's limits. Admin shows it in one line, "self-tests".
>
> If a test fails, Admin shows the reason, people who use that messenger see a short line in the app, and the administrator gets one message through a messenger that can still deliver it. That message says only which messenger failed. It passes the servers of the messenger that carries it, like any message there.

### ST-N. The owner's words and where they are

| The owner's words (tracker #6846) | Where | Test |
|---|---|---|
| Every bridge tests itself periodically with a hidden test user, in 0.9.13 | ST-1, ST-21, ST-B | release test 1 |
| It runs on a timer and on demand: one command, and a button in Admin | ST-21, ST-40 | release test 1, the tests of ST-40 |
| A model answer must come back; a fixed error sentence or silence is a failure | ST-17, ST-18 | release test 3 |
| The test user exists on every node with accounts and is created by the product | AUTH HA-2 | `test_the_account_is_made_at_every_kind_of_first_start` |
| It is not in the account list, sign-in screen, pickers, shared projects, thread lists, usage tables or messenger contacts; Admin sees only the result | ST-H, ST-41; AUTH, table of places | release test 5 |
| The result is local only, no telemetry ever | ST-39, ST-H | `a_run_leaves_no_trace`, release test 6 |
| A state for each bridge: ok, failing since, last reason, in Admin, both status commands and the node's health; the reason is logged | ST-19, ST-20, ST-33 to ST-36 | `test_failing_since_stays_the_first_failure` |
| It tells "the product failed" from "the messenger's own service cannot be reached" | ST-15, ST-18 | release test 4 |
| The self-test runs inside the node; the question enters where a real message would, as the hidden user, and goes the real way to the model and back | ST-2 to ST-8 | `a_run_sends_what_a_first_message_sends` |
| A named state for each bridge link, with an error code and the user's next step, the same in the status commands, Admin and the app | ST-42 | `test_status_command_admin_and_app_show_the_same_state` |
| Separately the bridge checks that it reaches the messenger's service; no second messenger account | ST-15, ST-1 | release test 4 |
| Hourly, at bridge start and after every update | ST-21 | `start_new_web_version_and_hour_each_cause_one_run` |
| It waits while the model is busy with a person | ST-22 | `test_a_person_holds_a_run_back_and_background_work_does_not` |
| Admin page, status commands and desktop app show a failure with the logged reason | ST-19, ST-33 to ST-36 | release test 2 |
| The admin gets one message through any bridge that still works | ST-38 | `the_admin_is_told_once_on_a_bridge_that_works` |
| People who use the broken bridge see a plain line in the app or web | ST-37 | `only_people_of_the_broken_bridge_see_the_line` |
| Nothing leaves the node | ST-27, ST-39 | release test 6 |
| Fully hidden: no listing, no password, no sign-in, only the test question, threads removed after each run, name reserved | ST-H, ST-31, ST-41; AUTH HA-3, HA-4, HA-10, HA-11 | release test 5 and the tests of AUTH §13.1 |
| "Admin should not be able to switch off test user": no off switch; an admin cannot disable, delete, rename or sign in as it | ST-25; AUTH HA-5 | `no_setting_or_variable_stops_a_run`, `test_no_admin_command_reaches_the_account` |
| A bridge that is switched off is not tested | ST-24 | `a_bridge_that_is_off_is_not_tested` |
| "Test user name needs to be ragon_healthcheck"; reserved in any letter case; the underscore is checked | AUTH HA-1, HA-11 | `test_the_name_is_reserved_in_any_form` |
| Bridges in 0.9.13, the other paths with the same user in 0.9.14 | Status line; AUTH HA-8 | `test_a_ticket_names_its_path` |
| A person who has the name keeps everything and becomes `ragon_healthcheck_1`; one notice to the admin; the update never stops for it | AUTH HA-13 to HA-16, HA-20 | `test_the_person_keeps_everything`, `test_one_notice_for_one_renamed_person_with_the_real_name` |
| One short section in the user docs | ST-M | `tests/test_docs_self_test.py::test_the_section_says_the_three_facts` |
| Exempt from every user, group and shared limit; in no person's usage; one line "self-tests" in Admin with its count | ST-I; AUTH HA-9 | `test_a_ticket_is_outside_every_budget`, `test_admin_shows_one_line_self_tests` |

### ST-O. Decided by the owner (2026-12-31)

1. **The admin and the people are told at the first failed test** (ST-20, ST-37, ST-38).
2. **The one message to the admin may pass the servers of Telegram, Discord or Signal.** It is a fixed text that names only the messenger that failed; the question, the answer, the reason and the model requests stay on the node.
3. **A send that was stopped, so that nobody knows whether the message arrived, is not sent again,** and Admin says that this is not known. This holds for every messenger.
