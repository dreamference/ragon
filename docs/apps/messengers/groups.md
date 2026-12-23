# Groups on each messenger

Allow a group on the primary before Ragon can answer in it. Everyone in the group can read the bot's
answers. Add members by their messenger user ID so a display-name change cannot change their access.

| Messenger | How the group reaches Ragon |
| --- | --- |
| [Signal](signal.md#signal-groups) | Someone mentions your linked account. Read what linking lets the bridge see before allowing a group. |
| [Telegram](telegram.md) | Someone sends `/ask@your_bot` with a question, or replies to one of the bot's messages. Turn it on [in the configuration](telegram.md#telegram-groups) first. Keep the bot's privacy mode on. |
| [Discord](discord.md) | Someone mentions the bot in a server channel you allow. |
| [Matrix](matrix.md#matrix-groups) | Someone mentions the bot in a room on the node's homeserver. Turn it on in the configuration first. |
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
access. A WeCom group has no folder, so Ragon declines every approval request there. Use a direct
conversation for tasks that need approval.

Group messages use their own conversation. Each change to the allow-list or named members is
recorded in the group administration log, which contains IDs and actions. To remove one
member, use `ragon chat wecom group members remove <chatid> <userid>`. To remove the group, use
`ragon chat wecom group remove <chatid>`.

## Give a group a folder

Without a folder, the owner and the named members get answers in a group and Ragon reads and changes
no files there. To let them start work, give the group one repository of the node's forge:

```text
ragon chat <messenger> group folder set <group> <organization>/<repository>
ragon chat <messenger> group folder show <group>
ragon chat <messenger> group folder clear <group>
```

`folder set` needs Ragon's web server running, repositories turned on for that messenger (`bridges`
under `[chat_repos]`), and a group you have allowed. Ragon makes a checkout of the repository for this
group. Tasks run only in that checkout, with the same sandbox as other work. It takes a repository and
not a path, so a group never works in one of your own folders.

Telegram, Discord and WeCom groups cannot have a folder: those companies' servers read the messages,
and Ragon sends no code there. Use the app for repository work. Signal groups cannot have one yet
either: `ragon signal group` manages them, and they get answers only.

- The group sees the answer and what the task changed. It is not offered files.
- When a task needs approval, the owner or a named member answers in the group. An approved command
  runs on your node, so name only people you trust with that. Only the owner can approve network
  access or more permissions. Anyone else gets one line saying who can approve.
- A request about anything outside the folder is declined without asking.
- `/night add <task>` queues a task for Night Shift in the group's folder, once `night_repos` under
  `[chat]` names that folder. `/auto pause|resume|run <id>` works for an automation that uses only this
  folder. The owner or a named member confirms each one in the group.
- Changing or clearing the folder starts a new conversation and closes open requests. The checkout and
  its files stay on the node.

## Read what happened in a group

Ragon records each message that tags the bot, and its answer, with the sender's ID and role. It
never records other messages. Messages over 30 days old are not shown, and the running bridge
deletes them.

```text
ragon chat <messenger> group history <group> [count]
ragon chat <messenger> group log <group> [count]
```

`history` shows the messages and answers. `log` shows your changes to the group and what Ragon
refused: a message, a stop or an approval from someone who may not, and a request of a task that was
declined without asking. Both show the newest 50 lines, or up to 1,000 with a count. A flood of
messages from people you have not named is counted once an hour instead of recorded line by line.
