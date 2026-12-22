# Windows node sidecars

**Planned** Search, image search, voice input and a private Git server on a Windows node, next to the model. These are not shipped yet; see [Windows on AMD Ryzen AI Max](windows.md) for what a Windows node does today.

The services and ports are on [Sidecars on every node](sidecars.md).

## The planned default

The services run as native Windows programs under the node service. Docker Desktop is never required.

## The optional WSL2 route

Instead, you can ask the installer to run them in one WSL2 distribution named `Ragon`. In an elevated PowerShell window:

```powershell
$env:RAGON_ENABLE_WSL = "1"
powershell -ExecutionPolicy Bypass -File .\install.ps1 -Role node
```

1. The first run enables WSL and asks you to restart. It does not reboot by itself.
2. After the restart, set the variable again and run the same command.

To see every step without changing anything, add `-WhatIf`.
