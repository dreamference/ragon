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

### Images

KakaoTalk images are off by default. To enable them, set `chat_kakao_images = true` in the `[features]` table of the chat service's `config.toml`, then run `ragon chat start` to reload it. Send PNG, JPEG, GIF, or WebP images up to 20 MB. Approve an image Ragon offers to send back, up to 10 MB. Kakao retrieves it once through the public hooks address, and the link expires within the callback window.

## Manage it

| Command | What it does |
|---|---|
| `ragon chat kakao users` | Lists the paired users. |
| `ragon chat kakao remove <key>` | Removes one user. |
| `ragon chat kakao off` | Turns KakaoTalk off. |
