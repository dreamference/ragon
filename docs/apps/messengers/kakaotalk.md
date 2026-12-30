# KakaoTalk

Ask Ragon questions in a one-to-one chat with your KakaoTalk channel.

1. Create a chatbot and channel in the [Kakao chatbot admin center](https://chatbot.kakao.com). Set up [remote access](../../nodes/remote.md) and enable the public callback address on your node:

   ```bash
   ragon-admin remote hooks on
   ragon chat kakao setup
   ```

2. Setup prints a skill URL and the blocks to create. Keep the URL private. Add the fallback and approval blocks with callbacks on, and the answer block with its callback off. Deploy the bot and add the channel as a friend.
3. On the node, run `ragon chat start`. Sign in on the node with `ragon login` if needed and run:

   ```bash
   ragon pair kakao
   ```

4. Send the channel `/pair` followed by the printed code, then send a short question. On a node without accounts, use `ragon chat kakao pair` to issue the code.

## Use and manage the channel

Your thread continues after a pause by default. See [conversation settings](overview.md#keep-or-start-a-conversation) to start fresh or enable a timeout.

Kakao can read messages and answers sent through the channel. Approvals appear as quick replies. If an answer takes longer than Kakao waits, use the `/answer` quick reply. The bridge pauses in air-gapped mode.

Use `ragon chat kakao users` to list pairings, `ragon chat kakao remove <key>` to remove one and `ragon chat kakao off` to turn the bridge off.

## Images

Images are off by default. Set `chat_kakao_images = true` under `[features]` in `~/.config/dreamference/config.toml` and run `ragon chat start` again. You can then send PNG, JPEG, GIF or WebP images up to 20 MB, and approve an image Ragon offers to send back, up to 10 MB. Kakao fetches it once through the public callback address before the link expires.
