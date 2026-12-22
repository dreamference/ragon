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
