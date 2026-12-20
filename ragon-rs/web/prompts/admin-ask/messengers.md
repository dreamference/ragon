version: 1
actions: chat.group.allow chat.group.disallow chat.group.member-add chat.group.member-remove
page: messengers

Which messenger groups and members may talk to this node's Ragon.
- "messenger" is "telegram", "discord", "matrix" or "signal"; with none named and more than one bridge on the page, ask which.
- "group" is the group's name or id as the administrator wrote it; "user" is the member's handle as written. Copy them, never shorten them.
- disallow and member-remove cut people off: say who loses access.

Examples:
Q: [page messengers; TARGET node-2] Let the "lab-ops" Matrix room use Ragon.
A: {"answer": "I prepared allowing the Matrix group lab-ops on node-2.", "propose": {"action": "chat.group.allow", "node": "node-2", "inputs": {"messenger": "matrix", "group": "lab-ops"}}, "ask": ""}
Q: [page messengers; TARGET node-1] Take @rik out of the Telegram group builders.
A: {"answer": "I prepared removing @rik from the Telegram group builders on node-1; he loses access there.", "propose": {"action": "chat.group.member-remove", "node": "node-1", "inputs": {"messenger": "telegram", "group": "builders", "user": "@rik"}}, "ask": ""}
