# Matrix {#matrix-over-tailscale}

Ask Ragon from Element X using a private Matrix homeserver on your node.

## Connect over Tailscale

1. Sign in to the same Tailscale network on the node and your phone. [Enable HTTPS certificates](https://tailscale.com/docs/how-to/set-up-https-certificates) for that network.
2. On the node, start the homeserver and create your Matrix account:

   ```bash
   ragon-admin matrix start --network tailscale
   ragon-admin matrix add-user me
   ragon chat start
   ```

3. In Element X, use the HTTPS homeserver address from setup and the credentials printed by `add-user`. Accept the invitation from Ragon and send a short question.

On a node with [accounts](../../nodes/accounts.md), the chat must first be paired with your account.
Run `ragon pair matrix` where you are signed in and send the code to the bot. The bot also names this
command to a person who is not paired.

## Use Ragon's private network instead

If you use Ragon's [remote access](../../nodes/remote.md), the homeserver can use that private network. For a new homeserver, use `ragon-admin matrix start --network overlay` and follow the printed connection details. Keep the homeserver's address stable because Matrix account IDs include it.

## Who can read a direct chat {#matrix-private}

Your thread continues after a pause by default. See [conversation settings](overview.md#keep-or-start-a-conversation) to start fresh or enable a timeout.

Before the bot reads a message in a direct chat, and before each thing it sends there, it asks the
homeserver who can read the room. It uses the room only when you are the one other person in it.
Someone who is invited and has not joined yet counts. So does anyone who could join without an invitation.

People who join a Matrix room later can often read its earlier messages. The bot turns that off for
new messages in a direct chat. In a room where it may not change this setting it says so and leaves.
Use the direct chat it opened with you, or start a new one. If the homeserver does not answer, the bot
reads and sends nothing.

## Answer in a room with other people {#matrix-groups}

The bot leaves every room with more than one other person. To let it stay, add this to the node's
configuration and restart the bridge with `ragon chat start`:

```toml
[features]
messenger_groups = true

[chat]
matrix_groups = true
```

1. Create a new unencrypted room, and invite the others before you write to the bot. It accepts an invitation from a person who already has a direct chat with it, and leaves encrypted rooms. Your direct chat cannot become a group: the bot leaves it when another person is invited.
2. Mention the bot. It answers once, with the command that allows this room and the room's ID.
3. Run that command on the primary, type `yes` after the notice that every member can read the answers, and name each other member who may ask: `ragon chat matrix group members add '<room>' '<@user:server>'`. Keep the quotes: a shell reads the `!` of a room ID otherwise.

Named members, and you once your own account is paired with `ragon pair`, then mention the bot with a question or a task. It reads
only messages that mention it or reply to it, and no files or edits. Mention it with `/stop` to stop
the running answer. A room can have [a folder to work in](groups.md#give-a-group-a-folder); a request
for approval then appears in the room, and a named member answers it with a ✅ or ❌ reaction.

## Manage the homeserver

- `ragon-admin matrix status` shows the homeserver's status.
- `ragon-admin matrix stop` stops it and keeps messages and accounts.
- `ragon-admin matrix push on` enables outbound push notifications. The homeserver starts with push off.
