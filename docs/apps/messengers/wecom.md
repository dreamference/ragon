# WeCom (team WeChat)

**Not in a release yet.** This route is built and tested against a stand-in of WeCom's service, not yet against a real organisation.

WeCom is Tencent's work messenger. **Tencent reads the messages** you and the bot exchange; use it only for questions you would not mind Tencent reading. It is for a team: members of your WeCom organisation talk to the bot one to one, or in an internal group where they mention it. Personal WeChat users cannot reach it.

1. In your WeCom organisation, an admin allows bot creation (Intelligent zone → Intelligent bots → permissions) and creates a bot in API mode with a **long connection**. Copy its BotID and Secret.
2. On the node, run `ragon chat wecom setup`. It asks you to type `yes`, then for the BotID and the Secret (not shown as you type). Run `ragon chat start`.
3. Pair members with `ragon chat wecom add <userid>`. Only paired members are answered; anyone else gets one fixed line.
4. For a group, `ragon chat wecom group allow <chatid>`; `ragon chat wecom group list` and `ragon chat wecom group remove <chatid>` manage them.

Approvals are text: reply `YES` or `NO` with the code shown. `ragon chat wecom users` and `ragon chat wecom remove <userid>` manage members, and `ragon chat wecom off` deletes the stored Secret and the pairings. One bot has one connection: a second `ragon chat` with the same bot ends the first, which says so in its status. At `/airgapped on` WeCom pauses. While it is on, [`ragon-admin audit egress`](../../reference/admin.md) lists it as a declared exception.
