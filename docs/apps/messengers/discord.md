# Discord

Discord is the least private messenger: Discord's servers keep every message you and the bot
exchange, unencrypted, tied to your Discord account. Use it only for questions you would not mind
Discord reading.

1. Create an application in Discord's Developer Portal, give it a bot, and leave the bot private
   (*Public Bot* off) with no privileged intents. Setup refuses a public bot, or one with the
   *Message Content* intent.
2. On the node, run `ragon chat discord setup`. It asks you to type `yes`, then for the bot token,
   which is not shown as you type and is kept only in the bridge's state, readable by you alone.
   It prints a link that adds the bot to your account.
3. Run `ragon chat discord pair` and send the code it prints to the bot in a direct message, as
   `/pair <code>`, within 10 minutes. The code works once. Then run `ragon chat start`.

Discord is off until you run `ragon chat discord setup`; it ships with Ragon but does nothing before that. The bot answers only you, and only in your direct messages with it, unless you turn on [server channels](#server-channels). Anyone else is told once a day
that the bot is private; servers it is added to are left at once, except one you name as
`discord_home_server` under `[chat]` so that you can message the bot. A status line with a **Stop**
button shows while an answer is written, and approvals come as buttons.

With `discord_web_url` under `[chat]` set to your HTTPS front for `ragon web`, `/app` and the
repository notices carry an **Open** button that opens the chat in `ragon web`. Signing in there
is the same as from any browser: your Ragon username and password.

## Server channels

Server channels are off by default. To use the bot in one, add both lines to the node's
configuration and restart the bridge with `ragon chat start`:

```toml
[features]
messenger_groups = true

[chat]
discord_groups = true
```

The bot then stays in the servers it is added to, and stays silent until you allow a channel on the
primary. Everyone who can read the channel can read the answers, and Discord keeps them.

```text
ragon chat discord group allow <channel id> [name]
ragon chat discord group members add <channel id> <user id>
```

The bot answers you and the members you named, when a message mentions it or replies to one of its
messages. It gets no other message's text, reads no files there, and declines every approval
in a channel: use a direct message for work that needs one. `/stop` and the **Stop** button work for
the same people. `/stop` appears within a minute of allowing the channel.

## Manage Discord

`ragon chat status` lists the paired accounts, `ragon chat discord users` and
`ragon chat discord remove <id>` manage them, and `ragon chat discord off` deletes the token and the
pairings and withdraws the bot's commands. Delete the application in the Developer Portal as well.

While Discord is on, the node reaches Discord's servers outbound only (no inbound port, no webhook). Four names are looked up: `discord.com`, `gateway.discord.gg`, `cdn.discordapp.com` and `media.discordapp.net`; `ragon-admin audit egress` expects exactly those and no others. With `/airgapped on` the bridge pauses.
