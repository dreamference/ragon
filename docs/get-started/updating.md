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
