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

## Manage the homeserver

- `ragon-admin matrix status` shows the homeserver's status.
- `ragon-admin matrix stop` stops it and keeps messages and accounts.
- `ragon-admin matrix push on` enables outbound push notifications. The homeserver starts with push off.

## Answer in a Matrix room with more people {#matrix-groups}

The bot leaves every room with a third person. To let it stay, add this to the node's configuration
and restart the bridge with `ragon chat start`:

```toml
[features]
messenger_groups = true

[chat]
matrix_groups = true
```

1. Create a new, unencrypted room. Invite everyone and the bot before the first message. Only a user the bot already talks to can invite it.
2. Mention the bot: `@ragon hello`. It answers once, with the command that allows this room and the room's ID.
3. Run that command on the primary and type `yes`: everyone in the room can read the answers.
4. Add the people who may start tasks with `ragon chat matrix group members add <group> <user ID>`, and [give the room a folder](groups.md#give-a-group-a-folder) if they should work in a repository.

The bot reads a message that mentions it or replies to one of its messages, and nothing else. It does
not open files sent there. To stop its answer, mention it with `/stop`. When a task needs approval,
react with ✅ or ❌ to the request.

A direct conversation cannot become a group, because private answers and approvals go there. If you
invite a third person to one, the bot leaves it.
