# KakaoTalk

You can talk to your node from KakaoTalk through a chatbot channel of your own. You write a task in a one-to-one chat with the channel, read the answer there, and approve or decline a step with a quick reply.

**Privacy.** KakaoTalk is not private. Everything you send and every answer passes through Kakao's servers in plain text, and Kakao can read and keep it under its own terms and Korean law. Answers can contain mail, files and code that Ragon read for you. Setup says so and asks you to type `yes`. KakaoTalk is off until you do, and `ragon-admin audit egress` lists it as a declared exception while it is on.

## What you need

- A Kakao chatbot of your own in the [chatbot admin center](https://chatbot.kakao.com), with a channel people can add as a friend.
- Your node's hooks name, the public address Kakao calls. It comes from the remote setup: run `ragon-admin remote setup` once, then `ragon-admin remote hooks on`. See [Away from home](../../nodes/remote.md). Without it, `ragon chat kakao setup` stops and says so; there is no other way in.
- `ragon web` running on the node (`ragon web start`).

## Turn it on

1. `ragon chat kakao setup` at a terminal on the node. It prints the consent text, waits for `yes`, asks for the bot id shown in the admin center, and prints a **skill URL** and the three blocks to make. The URL holds a secret; keep it private.
2. In the admin center, make one skill with that URL and three blocks that call it: a fallback block for every message (callback on), an Approve / Decline block for the quick replies `/approve <code>` and `/decline <code>` (callback on), and an Answer block for the quick reply `/answer` (callback off).
3. Deploy the bot. This takes up to 30 minutes. Add the channel as a friend in KakaoTalk.
4. `ragon pair kakao` prints an eight-digit code. Write `/pair <code>` to the channel. On a node without accounts, use `ragon chat kakao pair`.
5. `ragon chat start`.

## Use it

A message becomes a chat on the node, like [Telegram](telegram.md). Approvals appear as Approve and Decline quick replies. Fixed lines (consent, "working…", approvals, errors) come in English, Korean and Simplified Chinese, chosen from the language of your message; `language = "en"`, `"ko"` or `"zh"` under `[chat]` in `~/.config/dreamference/config.toml` overrides it.

- When an answer takes longer than Kakao waits for, it is held and the `/answer` quick reply fetches it.
- There are no group chats: a channel chatbot answers one-to-one chats only.
- At `/airgapped on` KakaoTalk pauses and says so in one line.
- Night Shift's morning push is not sent to KakaoTalk.

## Manage it

| Command | What it does |
|---|---|
| `ragon chat kakao users` | Lists the paired users. |
| `ragon chat kakao remove <key>` | Removes one user. |
| `ragon chat kakao off` | Turns KakaoTalk off. |

## The shared relay (no relay box)

Kakao has to reach your node from the internet. Without a relay box of your own, the shared relay run by the Ragon project can carry it; it is off unless you turn it on.

### What the shared relay reads

The shared relay run by the Ragon project reads your KakaoTalk messages and the answers while it passes them on. It stores none of them. Use your own relay box to keep them from it.

In plain words: the shared relay ends the connection with Kakao for the project's names, so every KakaoTalk message to your node, and every answer back, is plain text inside the relay's process for a moment. It also sees the name called, the time, the sizes and the address of Kakao's servers. It writes none of that to disk and its logs hold counts only, but whoever runs the relay, or anyone who takes over its host, can read those messages while they pass, and a change to the relay's code could keep them. It then sends them on to your node over your node's own outbound tunnel. That is the project's choice for users with no relay box, and the cost is stated here, not softened.

- `ragon chat kakao relay on` shows that sentence, asks you to type `yes`, and refuses to go on without it. Nothing connects before that.
- `ragon chat kakao relay status` repeats it.
- `ragon chat kakao relay off` ends the relay and frees your name.

