# Windows node sidecars

**Planned** This page describes the design. Windows node sidecars are not shipped yet; see [Windows on AMD Ryzen AI Max](windows.md) for what a Windows node does today.

The engine stays native on Windows. The sidecars and the forge run in one WSL2 distribution named `Ragon`, which the node installer imports from a tarball the release ships (x64 for x64 nodes, arm64 for Arm). Docker Desktop is never required: the distribution runs Docker Engine itself.

## Install

In an elevated PowerShell window:

```powershell
powershell -ExecutionPolicy Bypass -File .\install.ps1 -Role node
```

1. The first run enables WSL and asks you to reboot. It does not reboot by itself.
2. After the reboot, run the same command again. It imports the distribution, writes `.wslconfig` and starts the sidecars.

To see every step without changing anything, add `-WhatIf`.

## What to expect

- The distribution needs about 3 to 5 GB of disk and its images about 15 GB.
- `.wslconfig` caps the distribution's memory and uses mirrored networking, so a sidecar's loopback port is the host's loopback port.
- The node service starts the distribution at boot and stops it with the node. When memory runs short the supervisor stops the distribution before the engine.
- Speech-to-text runs on the CPU. Nothing in the distribution uses the GPU.
- `/airgapped on` keeps sandboxed commands away from `wsl.exe` and Docker.
- `ragon update` updates the images by digest, and the distribution by tarball when its base changes. A failed update rolls back to the previous tarball.

Check the state with `ragon server status`, which prints one `sidecar:` line for each sidecar. The table of sidecars is on [Sidecars on every node](sidecars.md).
