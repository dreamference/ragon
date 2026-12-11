# Groups on each messenger

!!! note "Planned for 0.9.11, not in 0.9.10"
    Groups are planned for 0.9.11. In 0.9.10 every bridge answers one-to-one chats only.
    This page describes the planned behaviour so you can judge it before it ships.

A group is a chat with several people. Once the owner allows it, Ragon answers in it when a member
**tags** it. The same roles, the same trigger and the same limits apply on every messenger; only the
way a messenger spells a group and a mention differs.

## The roles

| Role | Who | May |
|---|---|---|
| **Owner** | The account paired with the bridge on that messenger | Ask questions, name and remove members, switch the group off. With a bound folder, start and approve group tasks. |
| **Named member** | A messenger user the owner added for that group | Ask questions. With a bound folder, start and approve group tasks. |
| **Anyone else** | Every other member of an allowed group | Ask: answers only |

- Members are kept by the messenger's stable user id, never by display name, so a rename changes nothing.
- Anyone else gets **answers only**: no folder, no files, no shell, no Apps, no memory of your other
  threads, no approvals. Web search is allowed. A later tag by the owner or a named member never gives
  an earlier request from someone else any tools: each turn takes the role of the person who sent it.
- Answers-only turns are limited to 10 per hour per person and 60 per hour per group; over the limit the bot says one line, once per hour.
- Approvals in a group are answered only by the owner or a named member. A tap from anyone else is ignored.

## Allowing a group

The bot answers in a group only after the owner allows it on the primary node, with
`ragon chat <messenger> group allow <group>` (or the Admin page). In any other group it says one line
naming that step and stays silent from then on; it remains a member so you can allow the group later.

When you allow the group, you can bind it to one folder or repository on your nodes.
The owner and named members can start tasks in that folder. Without a bound folder,
everyone gets answers only, including the owner and named members.

!!! warning "Answers go to the whole group"
    Every member of the group can read the bot's answers. Check who else has access before
    you confirm with a typed `yes`.

    - Signal group messages are end-to-end encrypted. The Signal service cannot read them.
      Your linked device can read every message in every Signal group you belong to.
      This includes groups you haven't allowed and messages that never tag you.
      [Read what linking your Signal account shares.](signal.md#groups)
    - Telegram can read messages in its cloud groups.
    - Discord can read messages in its server channels.
    - Your Matrix homeserver on the node can read messages in the bridge's rooms.
    - Tencent can read messages in WeCom internal groups.
    - Ragon does not answer in WeChat or KakaoTalk groups.

Name members with `ragon chat <messenger> group members add|remove|list <group> <user>`.

## What counts as a tag

A tag is the messenger's own mention of the bot, or a reply to one of the bot's messages. A message
that is neither is not answered and not stored. The group has one thread, which holds the tagged
messages and the answers only.

| Messenger | Group form | Notes |
|---|---|---|
| Telegram | groups and supergroups | Privacy mode stays on, so untagged messages never reach the bridge |
| Discord | a server text channel you allow | The Message Content intent stays off: mentions are exempt |
| Matrix | rooms on the node's own homeserver | Members are users you created on the node |
| [Signal](signal.md#groups) | your own groups, through your linked account | Read the risk on the Signal page first |
| WeCom | internal groups of the organisation | The bot's @mention |
| WeChat, KakaoTalk | not yet decided | Groups are never allowed until the check is done |

`/airgapped on` applies to group turns as to every turn: an answers-only turn then has no web search.
The admin log keeps every tagged group message and answer for 30 days, with the sender and role;
untagged messages are never in it.
