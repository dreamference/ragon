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
