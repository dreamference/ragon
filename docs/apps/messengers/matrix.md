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

## Use Ragon's private network instead

If you use Ragon's [remote access](../../nodes/remote.md), the homeserver can use that private network. For a new homeserver, use `ragon-admin matrix start --network overlay` and follow the printed connection details. Keep the homeserver's address stable because Matrix account IDs include it.

## Answer in a room with other people {#matrix-groups}

The bot leaves every room with more than one other person. To let it stay, add this to the node's
configuration and restart the bridge with `ragon chat start`:

```toml
[features]
messenger_groups = true

[chat]
matrix_groups = true
```

1. Create a new unencrypted room, and invite the bot once someone else has joined. It accepts an invitation from a person who already has a direct chat with it, and leaves encrypted rooms. Your direct chat cannot become a group: the bot leaves it when another person joins.
2. Mention the bot. It answers once, with the command that allows this room and the room's ID.
3. Run that command on the primary, and name each other member who may ask: `ragon chat matrix group members add '<room>' '<@user:server>'`. Keep the quotes: a shell reads the `!` of a room ID otherwise.

Named members, and you once your own account is paired with `ragon pair`, then mention the bot with a question or a task. It reads
only messages that mention it or reply to it, and no files or edits. Mention it with `/stop` to stop
the running answer. A room can have [a folder to work in](groups.md#give-a-group-a-folder); a request
for approval then appears in the room, and a named member answers it with a ✅ or ❌ reaction.

## Manage the homeserver

- `ragon-admin matrix status` shows the homeserver's status.
- `ragon-admin matrix stop` stops it and keeps messages and accounts.
- `ragon-admin matrix push on` enables outbound push notifications. The homeserver starts with push off.
