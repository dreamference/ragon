# Admin mode

Check your node's health, manage accounts and run maintenance from the Admin view.

![The Admin dashboard of one node, showing that it is up with no active problems](../assets/desktop/admin.png){ width="1280" height="800" loading="lazy" }

## Open Admin

1. Open the [Web UI](web.md) on your primary node and sign in with an administrator account.
2. Select **Admin** in the top bar.
3. On **Dashboard**, select a node to see its current health and history.

The available actions depend on your account and the selected node. Some actions ask you to enter your password again. For certain destructive actions, you also type the node's name. Open **Jobs** to follow a long operation or cancel it where available.

## Usage

Open **Usage**, choose a UTC date range, and group the report by user, group, or day.
The report shows token totals and observed daily peaks for distinct signed-in devices,
web sessions, and active API keys. The **Web sessions** column covers browser sign-ins,
including sessions observed by the node's public web listener. The counts stay on the
node. You can export the report as CSV.

## Actions to type on the node {#node-commands}

Some changes need root on the node, and the web server cannot make them. The page then shows the command to type in a terminal on that node, with a **Copy** button:

- **Server**: start and restart the model server.
- **Nodes**: enable or disable a node, provision nodes and prepare one.
- **Remote access**: set it up or remove it.
- **Messengers**: set up, start, stop or remove Signal, and start Matrix.
- **Sidecars**: install the desktop app's packages.
- **Services**: reboot or shut down the machine.

The commands use the default options. The [administrator command reference](../reference/admin.md) and the [Signal guide](messengers/signal.md) list the others.

## Restart and rollback on Linux

In **Services**, restarting the model server replaces its gate and keeps the model loaded. **Restart updated services** does the same when you select **Server**. If the gate is absent, use `ragon-admin server start` on the node.

The legacy Admin rollback restores the backed-up programs and version file. Check each node's result for services that still need a restart.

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
| See the state of each node, drain one or limit sessions ([guide](../nodes/manage-cluster.md)) | **Nodes** |
| Check the model server, or copy the command that restarts it | **Server** |
| Invite a person or review account actions | **Accounts** or **Audit** |
| Check web search, image search and dictation | **Sidecars** |
| Set the node's air-gap policy | **Sidecars** |
| Check certificate expiry or revoke an API key | **Keys and certificates** |
| Check the node or download a scrubbed support bundle | **Host** |

See [Node monitoring](../nodes/monitoring.md) for health checks and the [administrator command reference](../reference/admin.md) for terminal controls.
