# Admin mode

Check your node's health, manage accounts and run maintenance from the Admin view.

## Open Admin

1. Open the [Web UI](web.md) on your primary node and sign in with an administrator account.
2. Select **Admin** in the top bar.
3. On **Dashboard**, select a node to see its current health and history.

The available actions depend on your account and the selected node. Some actions ask you to enter your password again. For certain destructive actions, you also type the node's name. Open **Jobs** to follow a long operation or cancel it where available.

## Ask about a setting {#ask-advisor}

Use **Ask** inside Admin to find out what a setting does and where to change it. Try “Where can I see which services are running?” Open the suggested page and make the change there. Ask can point to the wrong place, so check the setting and selected node before applying a change.

Applying changes from an Ask review card is planned. The current Admin advisor explains settings and links to their pages.

### Keys and passwords {#ask-refusals}

Use the relevant Admin form when a setting needs a key or password. Ask rejects questions containing pasted credentials.

## Find a control

| To do this | Open |
| --- | --- |
| Check node health or view resource history | **Dashboard** |
| Follow a long action and see its output | **Jobs** |
| Check or restart the model server | **Server** |
| Invite a person or review account actions | **Accounts** or **Audit** |
| Check web search, image search and dictation | **Sidecars** |
| Set the node's air-gap policy | **Settings** |
| Check certificate expiry or revoke an API key | **Keys and certificates** |
| Check the node or download a scrubbed support bundle | **Host** |

See [Node monitoring](../nodes/monitoring.md) for health checks and the [administrator command reference](../reference/admin.md) for terminal controls.
