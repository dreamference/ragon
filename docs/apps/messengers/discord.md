# Discord

Ask Ragon questions in a direct message with your own Discord bot.

1. Create a bot in the [Discord Developer Portal](https://discord.com/developers/applications). Keep it private and leave the **Message Content** privileged intent off. Discord can read messages and answers sent through the bot.
2. On your Ragon node, run the commands below. Give setup the bot token when asked, then use the link it prints to add the bot.

   ```bash
   ragon chat discord setup
   ragon chat start
   ```

3. On the node, sign in with `ragon login` if needed and run:

   ```bash
   ragon pair discord
   ```

4. Send the bot `/pair` followed by the printed code in a direct message. Then send a short question.

On a node without accounts, issue the code on the node with `ragon chat discord pair`.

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

## Use and manage the bridge

Your thread continues after a pause by default. See [conversation settings](overview.md#keep-or-start-a-conversation) to start fresh or enable a timeout.

Approvals and the stop control appear in the direct message. The bridge connects to Discord from the node and pauses in air-gapped mode.

Use `ragon chat status` to check the bridge, `ragon chat discord users` to see pairings and `ragon chat discord remove <id>` to remove one. Run `ragon chat discord off` to turn the bridge off and remove its local setup.
