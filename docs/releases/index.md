---
title: Releases and versions
description: Get the latest Ragon release, check your version, install a given one and verify downloads.
---

# Releases and versions

Stay on the latest Ragon release with one command, and check what you are running.

```bash
ragon --version    # what you have
ragon update       # install the latest release
```

`ragon update` replaces the `ragon` programs and, where the installer added it, the desktop app.
On a Linux node, also run the release installer again to update `ragon-admin`:
[Updating a release](../get-started/installation.md#updating-a-release).

## Where releases are published

Every release is on [GitHub Releases](https://github.com/dreamference/ragon/releases), with its
release notes and downloads. The [latest release](https://github.com/dreamference/ragon/releases/latest)
is the one `ragon update` and the installers use.

`ragon update` never installs a pre-release or a draft.

## Install a particular version

Name the version you want. Linux or macOS client:

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash -s -- --role client --version 0.9.10.1
```

Windows client, in PowerShell:

```powershell
& ([scriptblock]::Create((irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1))) -Version 0.9.10.1
```

For a node, use `--role node` on Linux or macOS. Going back to an older node release is not a
supported rollback yet.

## Check a download

The installers and `ragon update` check the release's signature and file checksums for you.
To check by hand, see [Checking a release by hand](../get-started/installation.md#checking-a-release-by-hand).
