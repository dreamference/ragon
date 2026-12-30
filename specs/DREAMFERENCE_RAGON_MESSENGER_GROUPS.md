# Ragon in group chats: the bot answers when tagged, on every messenger

**Status:** *Proposed 2026-12-07 for 0.9.11; nothing built.* The owner's decisions of 2026-12-07 are in §0, and the owner's answers to the open points of §12 (questions Q116 to Q121) are folded in; Q118 is a coordinator default the owner may veto.

**Spec owner:** the owner. **Depends on:** [RAGON_CHAT](./DREAMFERENCE_RAGON_CHAT.md) (the bridge hub, threads, approvals, the bridge policy), [RAGON_SIGNAL](./DREAMFERENCE_RAGON_SIGNAL.md), [RAGON_DISCORD](./DREAMFERENCE_RAGON_DISCORD.md), [RAGON_MESSENGERS_KAKAO_WECHAT](./DREAMFERENCE_RAGON_MESSENGERS_KAKAO_WECHAT.md) §16, [RAGON_BRIDGES_ON_PRIMARY](./DREAMFERENCE_RAGON_BRIDGES_ON_PRIMARY.md), [RAGON_ASK](./DREAMFERENCE_RAGON_ASK.md) (the bridge policy file `ragon-rs/web/policy.json`).

---

## 0. Decisions (owner, 2026-12-07)

| # | Decision | What it replaces |
|---|---|---|
| G-a | **On every messenger the Ragon bot can be added to a group** (Signal, Telegram, Matrix, Discord, KakaoTalk, WeChat and WeCom). | CHAT §4.2 "private chats with a paired user only" and "groups and channels: the bot leaves them"; DISCORD's "DM-only"; the Telegram adapter leaving groups; KAKAO_WECHAT KW-5 "one-to-one only". |
| G-b | **The bot answers when it is tagged** (mentioned) in the group. | The first answer of the same day, "answering only the owner", as the trigger. |
| G-c | **Anyone in the group may tag it.** | – |
| G-d | **Members the owner names may start tasks and approve; everyone else who tags it gets answers only.** | The coordinator's interim default (only the owner may start tasks), replaced by this answer. |
| G-e | **A security review is required.** | – |
| G-f | **An unknown group gets one line naming the owner's step, then silence** (Q116). **A reply to the bot's message counts as a tag** (Q117). **Answers-only turns may use web search** (Q119), **at most 10 per hour per person and 60 per hour per group** (Q120). | – |
| G-g | **Signal groups go through the owner's own linked account** (Q121): the bridge sees the messages of the owner's groups, and the docs say so plainly (§6.1). | This spec's earlier default of a dedicated bot number only. |
| G-h | A group with no folder bound gets answers only (Q118, coordinator default, owner may veto). | – |

The owner's one-to-one chats keep every rule they have today; this spec adds groups beside them. The explicit allow-list of GR-1 is this spec's rule, not an owner rule; what an unknown group gets is the owner's answer Q116. The open points of §12 are questions Q116 to Q121, all settled.

---

## 1. Scope

### 1.1 Goals

- A group the owner allows gets the bot; a tag from anyone there gets an answer in the group.
- The owner names members per group who may start tasks and answer approvals there.
- The same roles, the same trigger and the same limits on every messenger, in one place in the bridge hub, so a messenger adapter only maps its own group and mention events.

### 1.2 Out of scope for 0.9.11

- Channels, broadcast lists, communities and Telegram's guest mode or inline mode (the bot answers in groups it is a member of, only).
- Voice messages and calls in groups.
- Several Ragon bots in one group, or one group bound to several nodes.
- A group choosing its own model or system prompt.
- Reading untagged group messages for context (§3, GR-3).

---

## 2. Roles

| Role | Who | May |
|---|---|---|
| **Owner** | The paired owner account on that messenger (CHAT §4) | ~~Everything a one-to-one chat allows, in the group too~~ (2026-12-30, replaced by 0.1 / Views) Group tasks in the bound folder only. Private sessions, connected apps, secret questions and standing approvals stay private. Name and remove members; switch the group off |
| **Named member** | A messenger user id the owner has added for that group | Start tasks in the group's folder (§4), answer approvals for the group's tasks, ask |
| **Anyone else** | Every other member of an allowed group | Ask: answers only (§4.2) |

**Requirements.**

- **GR-1. Groups are allowed explicitly.** The bot answers in a group only after the owner allows it on the primary (`ragon chat <messenger> group allow <group>` or the Admin UI); in any other group it says one line naming the owner's step and stays silent from then on (owner answer Q116 of 2026-12-07: it stays a member but silent, rather than leaving, so the owner can allow the group without re-adding the bot). A test adds the stand-in bot to an unknown group and checks one line, then silence.
- **GR-2. Named members are per group and per messenger,** stored by the messenger's stable user id, never by display name. `ragon chat <messenger> group members add|remove|list <group> <user>` and the Admin UI change them; each change is written to the admin log (§7). A test renames a stand-in user and checks the role stays with the id.

---

## 3. The trigger

- **GR-3. A tag is the messenger's own mention of the bot, or a reply to one of the bot's messages** (owner answer Q117 of 2026-12-07: replies count as a tag). A message that is neither is not answered, not stored and, where the messenger allows it, never delivered to the bridge at all (Telegram's privacy mode left on; Discord's Message Content exemption for mentions; §8).
- **GR-4. One thread per group.** The group's thread holds the tagged messages and the bot's answers only; ~~it is shown in the owner's thread list with the group's name~~ (2026-12-30, replaced by 0.1 / Views). A test sends an untagged message between two tagged ones and checks the thread holds only the two. The group session is reachable only from the group and the app. It stays out of personal lists and private messenger selections ([Views](./DREAMFERENCE_RAGON_CHAT.md#views)).
- **GR-5. Answers go to the group,** visible to every member. Setup says so in one sentence the owner confirms with a typed `yes`, beside the vendor-reads-your-messages warning of each messenger.

---

## 4. What a tag may do

### 4.1 Named members and the owner: tasks

- **GR-6. The group's folder.** At `group allow` the owner binds the group to one folder or repository on the nodes (coordinator default, owner may veto, question Q118: no folder means answers only for everyone). A task started in the group runs there as a Work thread, placed by the primary like any task, with the same sandbox and approvals as the desktop app.
- **GR-7. Approvals in the group** are answered only by the owner or a named member of that group; a tap or reply from anyone else is ignored and answered with one line saying who may approve. A test answers one approval from a stranger, then from a named member, and checks only the second counts.
- **GR-8. Night Shift tasks and automations** can be queued from a group by the owner and named members, with the confirmation reply AUTOMATIONS requires (owner answer Q38 of 2026-12-07).

### 4.2 Anyone else: answers only

- **GR-9. The answers-only profile.** A tag from anyone else starts an Ask turn with no workspace, no file access, no shell, no `docs_*`, no `/apps`, no node files, no approvals and no memory of the owner's other threads; web search through `ragon-search` is allowed (owner answer Q119 of 2026-12-07). The profile is a named entry in `ragon-rs/web/policy.json`, enforced by the server like every bridge message, with conformance cases that try each refused capability. Each such tag is a thread of its own with one turn: when the turn ends, the link can no longer rename the thread or ask in it again. The Signal bridge, which runs as its own system account, opens the link with its own credential on `/ws/answers`; the route takes a phone bridge's credential only, and never from the internet.
- **GR-10. No escalation through the thread.** A later tag by the owner or a named member in the same group does not give an earlier stranger's request tools: each turn takes the role of the person who sent it. A test has a stranger ask for a file and a named member then reply "do it", and checks the stranger's request is not run.

---

## 5. Limits

- **GR-11. Rate limits,** counted on the primary per messenger user and per group: answers-only turns at most 10 per hour per user and 60 per hour per group (owner answer Q120 of 2026-12-07); over the limit the bot says one line once per hour. The Signal bridge counts them itself. Tasks from named members are not counted against these.
- **GR-12. Size:** a tagged message is cut at the messenger's limit and at 8,000 characters into the model; files follow KAKAO_WECHAT KW-1's 20 MB rule on every messenger (owner answer Q58 of 2026-12-07).
- **GR-13. `/airgapped on`** applies to group turns as to every turn; an answers-only turn then has no web search.

---

## 6. Per messenger

| Messenger | Group form | Mention event | Notes |
|---|---|---|---|
| Telegram | groups and supergroups | `entities` with a `mention` of the bot, or a reply to the bot | privacy mode stays on, so untagged messages never reach the bridge |
| Discord | a guild text channel the owner allows | a mention of the app; commands get the `GUILD` context for allowed guilds only | the Message Content intent stays off: mentions are exempt (DISCORD, the Message Content exemption row) |
| Matrix | rooms on the node's homeserver | `m.mentions` with the bot's user id, or a reply | members are users the owner created (`ragon-admin matrix add-user`) |
| Signal | the owner's own groups, through the owner's linked account (owner answer Q121 of 2026-12-07); groups the owner has not allowed are read by the bridge and dropped | a mention of the owner's own account, or a quote of a message the bridge sent; the bot's answers appear in the group under the owner's own name with a fixed prefix ("Ragon:") | the bridge sees every message of every group the owner is in (§6.1) |
| WeCom | internal groups of the organisation | the bot's @mention | with KAKAO_WECHAT KW10 |
| WeChat (iLink) | **[?]**, checked in KAKAO_WECHAT KW0 | **[?]** | a gap goes to the owner before acceptance |
| KakaoTalk | **[?]** (group chatbots of a channel), checked in KW0 | **[?]** | a gap goes to the owner before acceptance |

### 6.1 Risk the owner accepted: Signal through the owner's own account

The owner chose (Q121) that Signal groups run through the owner's own linked account rather than a separate bot number. Stated plainly, as the docs must state it:

- **The bridge sees every message of every Signal group the owner is in,** not only the allowed ones and not only the tagged ones. Signal gives a linked device the whole account; there is no per-group or mention-only filter on the account's side. The bridge drops a message of a group that is not allowed, or that does not tag the owner, without storing or forwarding it, but it has read it.
- **The bot speaks as the owner.** Its answers appear in the group under the owner's own name and number, marked only by the "Ragon:" prefix; other members cannot tell a reply the owner typed from one the model wrote except by that prefix.
- **A mention of the owner is the tag.** Members who mention the owner for a human reason also reach the bot in an allowed group; GR-9's answers-only profile still applies to everyone but named members.
- **GR-S1.** `ragon chat signal group allow` prints these three points and asks for confirmation before the first Signal group is allowed; the Signal docs page carries them in the same words. A test checks the prompt and the docs text.

---

## 7. Records

- **GR-14. The admin log** (KAKAO_WECHAT KW-6, owner answer Q60 of 2026-12-07) holds every tagged group message and answer for 30 days, with the sender's id and role, for every messenger; untagged messages are never in it.
- **GR-15. Each role change and each refusal** (an approval by a stranger, a refused capability, a rate limit) is a log line the Admin UI shows per group.

---

## 8. Platform table

The bridges run on the primary (BRIDGES_ON_PRIMARY); a task from a group runs where the primary places it.

| | DGX Spark | Linux AMD | Windows AMD | Windows RTX | Linux RTX | macOS |
|---|---|---|---|---|---|---|
| Runs the bridges and the group rules (as primary) | yes | yes | yes once a Windows primary exists (owner answer Q113, a new item of RELEASE_0911_PLAN §1) | the same for macOS | yes, once its box exists | the same as Windows AMD |
| A task from a group runs on this node | yes | yes | yes | yes, once its box exists | yes, once its box exists | yes |
| Gate run on this box | yes | yes | task placement only | task placement only | task placement only | task placement only |

---

## 9. Rows

Sizes are agent-days **[E]**. Box classes: *none*, *DGX Spark primary* (the test fleet's primary, with each messenger's stand-in), *test groups* (one real test group per messenger the owner's test accounts can make). Model class: *strongest* for policy and security rows, *mid* for adapters, *cheapest* for docs.

| Row | What | Depends on | Size | Box | Model |
|---|---|---|---|---|---|
| GR0 | The hub's group model: allowed groups, roles, the per-turn role (GR-1, GR-2, GR-4, GR-10), the commands and the Admin UI page | – | 3 | DGX Spark primary | strongest |
| GR1 | The answers-only profile in `policy.json` with its conformance cases (GR-9, GR-13) | GR0 | 2 | none | strongest |
| GR2 | Approvals and tasks in groups (GR-6, GR-7, GR-8) | GR0 | 2 | DGX Spark primary | strongest |
| GR3 | Rate and size limits, the records (GR-11, GR-12, GR-14, GR-15) | GR0 | 1.5 | none | mid |
| GR4 | Telegram groups | GR0 | 1.5 | DGX Spark primary | mid |
| GR5 | Discord guild channels | GR0 | 2.5 | DGX Spark primary | mid |
| GR6 | Matrix rooms | GR0 | 1.5 | DGX Spark primary | mid |
| GR7 | Signal groups through the owner's linked account: allowed groups read, others dropped unstored, the answer prefix, the §6.1 notice at `group allow` | GR0 | 2.5 | DGX Spark primary | mid |
| GR8 | WeCom, WeChat and KakaoTalk groups, as far as KW0 finds the vendors allow | GR0, KAKAO_WECHAT KW0, KW10 | 3 | DGX Spark primary | mid |
| GR9 | Hard security review: roles, the answers-only profile, escalation through the thread, approvals by strangers, the logs | GR1 to GR8 | 2 | none | strongest |
| GR10 | Docs: groups on each messenger, the roles, the warning, and the Signal risk of §6.1 in its own words on the Signal page | GR4 to GR8 | 1 | none | cheapest |
| GR11 | Live run in a real test group per messenger the owner's accounts allow | GR9 | 1 + owner time | test groups | mid |

About 23.5 agent-days **[E]** plus the owner's live run.

### 9.1 Acceptance per row

| Row | Accepted when |
|---|---|
| GR0 | GR-1, GR-2, GR-4 and GR-10's tests pass against a stand-in messenger |
| GR1 | Every conformance case refuses its capability in the server, with the web UI and the desktop app running the same cases |
| GR2 | GR-7's test passes; a named member's task runs in the group's folder and its diff is shown in the group |
| GR3 | A burst over the limit gets one line; an aged record is gone after 30 days |
| GR4 to GR8 | The stand-in for each messenger passes the shared group suite: an untagged message ignored, a stranger answered in the answers-only profile, a named member's task and approval, an unknown group answered once |
| GR9 | Findings fixed or ruled out in writing |
| GR10 | The docs build; no host name, address or person in the text |
| GR11 | One report per messenger with the shared suite run by hand in a real group; a messenger without group support is named in the report and in the docs |

---

## 10. Owner steps

1. One test group per messenger, with the test accounts (the KakaoTalk and WeChat ones after 12-17, owner answer Q55 of 2026-12-07).
2. Nothing extra for Signal: groups use the owner's linked account (Q121); the owner reads the §6.1 risk before `group allow` on Signal.

---

## 11. Security notes for the review (GR9)

- A group is a room where strangers talk to the owner's node. The answers-only profile is the boundary: it must hold in the server, not in the adapter.
- Prompt injection by a stranger aimed at a later named member's turn is the main risk; GR-10 and the per-turn role are the mitigation, and the review tries it.
- The vendor sees every tagged message and every answer, as in one-to-one chats; answers to strangers can still leak what the model knows from its context, which is why the profile carries no workspace and no memory.

---

## 12. Open points (each with its default)

| Point | Settled as | Source |
|---|---|---|
| P1 (Q116) an unknown group | One line naming the owner's step, then silence; the bot stays a member | ANSWERED, owner |
| P2 (Q117) replies as a tag | A reply to the bot's message counts as a tag | ANSWERED, owner |
| P3 (Q118) a group without a folder | Answers only for everyone, named members included | Coordinator default, owner may veto |
| P4 (Q119) web search for strangers | Allowed through `ragon-search` | ANSWERED, owner |
| P5 (Q120) rate limits | 10 answers per hour per person, 60 per hour per group | ANSWERED, owner |
| P6 (Q121) Signal groups | Through the owner's own linked account; the bridge sees the messages of the owner's groups (§6.1) | ANSWERED, owner |
