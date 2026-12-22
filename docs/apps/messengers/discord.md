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

## Use and manage the bridge

Approvals and the stop control appear in the direct message. The bridge connects to Discord from the node and pauses in air-gapped mode.

Use `ragon chat status` to check the bridge, `ragon chat discord users` to see pairings and `ragon chat discord remove <id>` to remove one. Run `ragon chat discord off` to turn the bridge off and remove its local setup.
