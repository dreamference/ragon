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

Approvals appear as buttons in the chat. The bridge pauses while air-gapped. Rich Telegram answers are planned for general availability.

## Open Work from Telegram {#work-on-a-repository-from-your-phone}

If your bot is configured with a Ragon web address over private HTTPS, send `/app` to open the page inside the Telegram app. Sign in with your Ragon account. If the node's Git service is running and exposes a repository to your account, choose it in **Repos** to work in a separate checkout.

If you only need browser access from your phone, follow [Web UI](../web.md). For the Telegram app button, set `telegram_mini_app_url` under `[chat]` in `~/.config/dreamference/config.toml` to your private HTTPS address and run `ragon chat start` again.

## Manage access

- `ragon chat status` shows whether the bridge is running.
- `ragon chat telegram users` lists paired accounts.
- `ragon chat telegram remove <id>` removes one pairing.
- `ragon chat telegram off` turns Telegram off and removes its local setup. Revoke the bot token with BotFather too if you are retiring the bot.
