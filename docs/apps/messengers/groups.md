# Groups on each messenger

Allow a group on the primary before Ragon can answer in it. Everyone in the group can read the bot's
answers. Add members by their messenger user ID so a display-name change cannot change their access.

| Messenger | How the group reaches Ragon |
| --- | --- |
| [Signal](signal.md#groups-through-your-own-account) | Someone mentions your linked account. Read what linking lets the bridge see before allowing a group. |
| [Telegram](telegram.md) | Someone mentions the bot or replies to one of its messages. Keep the bot's privacy mode on. |
| [Discord](discord.md) | Someone mentions the bot in a server channel you allow. |
| [Matrix](matrix.md) | Use rooms on the node's homeserver. |
| WeCom | A named member starts a text message with the bot's exact configured @mention. Tencent can read the messages. |
| [WeChat](wechat.md) and [KakaoTalk](kakaotalk.md) | Direct messages only. The bridge drops group messages. |

## Allow a WeCom group

Set `messenger_groups = true` under `[features]` in the node's configuration. Run
`ragon chat wecom setup`, enter the name members use to mention the bot, and start or restart the
bridge with `ragon chat start`. Leaving the bot name empty keeps the bridge in direct-message mode.

On the primary, run:

```text
ragon chat wecom group allow <chatid> [name]
ragon chat wecom group members add <chatid> <userid>
ragon chat wecom group list
```

Type `yes` after reading the group visibility notice. Name each member who may start or stop tasks,
including yourself if you want to use the bot in the group. A direct pairing alone gives no group
access. Ragon automatically declines approval requests from group tasks. Use a direct conversation
for tasks that need approval.

Group messages use their own conversation. Each change to the allow-list or named members is
recorded in the group administration log, which contains IDs and actions. To remove one
member, use `ragon chat wecom group members remove <chatid> <userid>`. To remove the group, use
`ragon chat wecom group remove <chatid>`.
