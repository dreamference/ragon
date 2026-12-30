# Telegram

Ask Ragon questions in a direct message with a Telegram bot you create.

1. In Telegram, message [@BotFather](https://t.me/BotFather), send `/newbot` and follow the prompts. Keep the bot token for setup. Telegram can read messages and answers sent through the bot.
2. On your Ragon node, run:

   ```bash
   ragon chat telegram setup
   ragon chat start
   ```

3. On the node, sign in with `ragon login` if needed and run:

   ```bash
   ragon pair telegram
   ```

4. Send the bot `/pair` followed by the printed code. Then send a short question to check the connection.

On a node without accounts, issue the pairing code on the node with `ragon chat telegram pair`.

## Use the bot

Your thread continues after a pause by default. See [conversation settings](overview.md#keep-or-start-a-conversation) to start fresh or enable a timeout.

Approvals appear as buttons in the chat. The bridge pauses while air-gapped. Rich Telegram answers are off by default; set `telegram_rich = true` under `[chat]` in `~/.config/dreamference/config.toml` and run `ragon chat start` again to enable them. For the supervised Telegram sidecar, set the flag in the node's `config.toml` if that file exists, then restart the sidecar.

## Open Work from Telegram {#work-on-a-repository-from-your-phone}

If your bot is configured with a Ragon web address over private HTTPS, send `/app` to open the page inside the Telegram app. Sign in with your Ragon account. If the node's Git service is running and exposes a repository to your account, choose it in **Repos** to work in a separate checkout.

If you only need browser access from your phone, follow [Web UI](../web.md). For the Telegram app button, set `telegram_mini_app_url` under `[chat]` in `~/.config/dreamference/config.toml` to your private HTTPS address and run `ragon chat start` again.

## Answer in a Telegram group {#telegram-groups}

The bot leaves every group it is added to. To let it stay, add this to the node's configuration and
restart the bridge with `ragon chat start`:

```toml
[features]
messenger_groups = true

[chat]
telegram_groups = true
```

1. Add the bot to the group and send `/ask@your_bot hello`. The bot answers once, with the command that allows this group and the group's ID.
2. Run that command on the primary. Everyone in the group can read the answers, and Telegram keeps them.
3. Name each member who may ask, by their Telegram user ID: `ragon chat telegram group members add <group> <user id>`. The ID of a person who asked and was refused is in `ragon chat telegram group log <group>`.

Named members, and you once your own account is paired with `ragon pair`, then ask with `/ask@your_bot` and a question, or
by replying to one of the bot's messages. With the bot's privacy mode on, which is Telegram's default, Telegram sends the bot only those.
If the bot is an administrator or its privacy mode is off, a mention works too, and Telegram sends
the bot every message; Ragon still reads only the ones that address it.

`/stop@your_bot` stops the running answer, for the same people. The bot reads no files, forwarded
messages or edits in a group, and declines every approval there: use a direct message for work that
needs one. A message sent anonymously as an administrator or as a channel is ignored. When
Telegram turns a group into a supergroup its ID changes, so allow it again.

## Manage access

- `ragon chat status` shows whether the bridge is running.
- `ragon chat telegram users` lists paired accounts.
- `ragon chat telegram remove <id>` removes one pairing.
- `ragon chat telegram off` turns Telegram off and removes its local setup. Revoke the bot token with BotFather too if you are retiring the bot.
