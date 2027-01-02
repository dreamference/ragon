# Update Ragon

Update the Ragon client, desktop app and node using the instructions for the machine you are on.

## Update a client

Quit the desktop app and then run:

```bash
ragon update
```

This installs the latest published release of the terminal client and its helpers. It also updates the desktop app if the installer registered it. If the updater says the app is still running, close it and repeat the command.

## Update a node

Finish active work before updating. An update can restart the model server, briefly disconnecting clients.

**Linux.** Run the client update above, then rerun the node installer to update the node tools, including `ragon-admin`:

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash -s -- --role node
```

On a DGX Spark, leave the model server running while the node installer downloads and checks the release files. If the installer asks you to stop the server, run `ragon-admin server stop` and then run the continuation command it prints. That command checks and reuses the staged release files.

**Apple silicon Mac.** From the account that installed the client, quit the desktop app and run:

```bash
sudo -H ragon update
```

**Windows.** Quit the desktop app. In PowerShell opened as administrator from the account that installed the client, run:

```powershell
& "$env:LOCALAPPDATA\Programs\Ragon\bin\ragon.exe" update
```

The Mac and Windows node updaters restore the previous server if the replacement fails the health check. Read the update summary before reconnecting. Open a fresh Ragon session and send a short prompt to check that the model answers.

## After a primary's update from 0.9.12: groups and limits

Read this if people have accounts on your node and you set groups or limits for them. Ragon 0.9.12 kept these settings under the user name only. If a name had gone from one person to another, the old settings could reach the wrong person, and the old file cannot show whose they are. So after the update **nobody is in a group and nobody has limits of their own** until an admin gives them back. The groups themselves, the limits of a group and the default limits of the fleet stay as they were.

**Until then a person can have a higher limit than before, or none.** For example, a person whom you had limited to 1 session gets the default of the fleet, such as 10 sessions. With no default, no limit applies. If that matters to you, give the settings back before people go on working. A person outside a group also does not get the nodes that are reserved for that group.

To give the settings back:

1. Open the **Accounts** page in Admin and go to **Settings without an owner**. It lists each old user name with its group and limits.
2. If the account with that name belongs to the same person, choose **Give to** with their name. The account then has the old group and limits again.
3. If it belongs to somebody else or to nobody, choose **Drop the settings of** with that name, and set what the account should have.
4. Check the limits that apply now in the list of accounts.

If sign-in fails right after the update, a program of 0.9.12 is still running: sign-in and the accounts do not answer until every program on the primary runs the new release. Restart the machine. If you started the accounts service of 0.9.12 by hand on a port other than the default, stop it before you update: the update looks for it only on the default port.

## Go back to an earlier version

`ragon update` never installs an older version. If your version is newer than the latest release, for example after a release was withdrawn, it says there is nothing to do. To go back, quit the desktop app and run the installer with the version you want in place of `X.Y.Z`.

On a Linux or Mac client:

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash -s -- --role client --version X.Y.Z
```

On a Windows client, in PowerShell:

```powershell
& ([scriptblock]::Create((irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1))) -Version X.Y.Z
```

Going back to an older node release is not a supported rollback yet. When a node update on a Mac or Windows fails its health check, the updater puts the previous server back by itself and says so in the summary.

Your sessions and settings are in `~/.ragon` and an update leaves them in place.

For a node that still does not answer, see [Node troubleshooting](../nodes/troubleshooting.md).
