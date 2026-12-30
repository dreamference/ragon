# WeChat

Ask Ragon questions in WeChat through Tencent's ClawBot connection.

1. Confirm that ClawBot is available for your WeChat account. On your Ragon node, run:

   ```bash
   ragon chat wechat setup
   ```

2. Read the consent prompt. Tencent can read messages and answers sent through the bridge. If you continue, scan the QR code in WeChat and follow the phone's prompts. The account that scans the code is paired.
3. On the node, run:

   ```bash
   ragon chat start
   ```

4. Send the bot a short question in WeChat.

## Use and manage the bridge

Your thread continues after a pause by default. See [conversation settings](overview.md#keep-or-start-a-conversation) to start fresh or enable a timeout.

The bridge connects from your node to Tencent and pauses in air-gapped mode. If replies stop, run `ragon chat status` to check the session.

Use `ragon chat wechat users` to list pairings, `ragon chat wechat remove <id>` to remove one, or `ragon chat wechat off` to turn the bridge off. Remove the bot from WeChat's plugin page if you are disconnecting it permanently.
