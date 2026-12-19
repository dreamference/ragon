# WeChat

You can talk to your node from WeChat through Tencent's own ClawBot plugin (iLink). No public address is needed: the node reaches out to Tencent, and nothing reaches in.

**Privacy.** WeChat is not private. Everything you send and every answer passes through Tencent's servers in plain text, and Tencent can read and keep it under its terms and Chinese law. Setup says so and asks you to type `yes`. WeChat is off until you do, and `ragon-admin audit egress` lists it as a declared exception while it is on. Ragon presents itself to WeChat as the ClawBot plugin; if Tencent stops accepting that, `ragon chat status` says so and a Ragon update is needed.

Looking for a third-party client instead? That is not part of Ragon and is against WeChat's terms; see the [add-on page](../../messengers-wechat-addon.md).

## What you need

- A WeChat account with the ClawBot plugin (Me, Settings, Plugins). It is rolling out gradually and, at the time of writing, is on iOS first.
- `ragon web` running on the node (`ragon web start`).

## Turn it on

1. `ragon chat wechat setup` at a terminal on the node. It prints the consent text and waits for `yes`.
2. A QR code is drawn in the terminal, with an address to open if it does not scan. Scan it in WeChat and enter the PIN if asked.
3. The account that scanned is paired automatically.
4. `ragon chat start`, then write to the bot in WeChat.

## Use it

A message becomes a chat on the node, like [Telegram](telegram.md). Approvals, images and files work: files and images up to 20 MB go both ways. Videos, voice messages and stickers are not taken. Progress is one "working…" line, not a live edit. Fixed lines come in English, Korean and Simplified Chinese; `language` under `[chat]` in `~/.config/dreamference/config.toml` overrides the choice.

- You write first: the bot answers your messages and does not start a chat. Night Shift's morning push is not sent to WeChat.
- When WeChat's session expires the bridge pauses for an hour, and `ragon chat status` shows when it resumes.
- WeChat is paused at `/airgapped on`.

## Manage it

| Command | What it does |
|---|---|
| `ragon chat wechat users` | Lists the paired users. |
| `ragon chat wechat remove <user>` | Removes one user. |
| `ragon chat wechat off` | Turns WeChat off. Remove the bot on WeChat's plugin page too; unbinding is WeChat's. |
