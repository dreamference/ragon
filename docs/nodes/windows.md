# Windows on AMD Ryzen AI Max

<p><strong class="new-0910">Comes in 0.9.10.1</strong> 0.9.10 is coming in December 2026; until it is tagged, <code>install.ps1</code> installs the 0.9.9.2 Windows client. The Windows 11 node on AMD Ryzen AI Max comes in 0.9.10.1, about a week after 0.9.10; 0.9.10 ships the Windows client, the desktop app and the Windows engine package, and this page describes the node as 0.9.10.1 installs it.</p>

From 0.9.10.1, Ragon serves the default 27B model directly on Windows 11 x64 machines powered by an **AMD Ryzen AI Max+ 395** processor and its integrated **Radeon 8060S** graphics (`gfx1151`), without WSL2 or Docker.

## Supported hardware and system

| Item | Requirement |
| --- | --- |
| Processor and graphics | AMD Ryzen AI Max+ 395 with Radeon 8060S (`gfx1151`, PCI ID `1002:1586`) |
| Memory | **64 GB** (entry tier) or **128 GB** (full tier) unified memory |
| Operating system | Windows 11 (`x64`), with current AMD Radeon graphics drivers for `gfx1151` |
| Smart App Control | Off while the Windows release binary is unsigned |
| 32 GiB machines | Client-only; starting `ragon-serve.exe` on a 32 GiB host is refused in plain words naming the installed memory, the host reserve and what the model needs |

Run the pre-install hardware check in PowerShell before downloading the model ([Will it run on your machine?](../get-started/will-it-run.md)):

```powershell
irm https://github.com/dreamference/ragon/releases/latest/download/fit.ps1 -OutFile fit.ps1
powershell -ExecutionPolicy Bypass -File .\fit.ps1
```

## Install and service layout

Once 0.9.10.1 is out, run the installer with `-Role node` in an **elevated PowerShell** window:

```powershell
irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1 -OutFile install.ps1
powershell -ExecutionPolicy Bypass -File .\install.ps1 -Role node
```

What `-Role node` sets up:

- **Native HIP model server (`ragon-serve.exe`)**: runs natively on the Radeon 8060S GPU over AMD HIP with paged KV cache and speculative decoding. Single-session starts (`--sessions 1`) omit unused side-prefill scratch, saving `1.2 GB` of idle memory.
- **Windows node service (`ragon-node`)**: supervised by `ragon-supervisor` so the model server starts automatically with Windows and recovers cleanly after pressure.
- **Terminal agent, web UI and desktop app**: `ragon`, `ragon web`, `ragon-app`, `ragon server start|stop|status` and `ragon audit egress` (Winsock loopback verification) are installed for your Windows account.

## Capabilities in 0.9.10

- **Text and coding agent turns**: serves the default `qwen3.8-27b-nvfp4-dflash2` model to local terminals, the desktop app, VS Code and LAN clients.
- **Structured output**: JSON schema and constrained output are built into `ragon-serve.exe` (`28/28` CTest pass including grammar and structured suites; 8-hour composed soak in final testing).
- **Image input**: refused in 0.9.10 with an HTTP 400 error (`"images are not supported on the HIP backend"`); text and structured requests are unaffected.

## Measured figures

> Measured 6 December 2026; final figures come with the release. The 8-hour composed soak and full W2 re-verification on the folded single-session trim head are in final testing.

| Metric | Measured on Windows 11 (`gfx1151`) |
| --- | --- |
| Model load time | **6.00 s** |
| Idle memory at 32K context (after single-session trim) | **24.74 GiB** with drafter (`22.14 GiB` without drafter) |
| Resident memory after 32K prompt | **27.76 GiB** on pre-trim W2 build (`26.48 GiB` single-rep check after trim; folded-head W2 in final testing) |
| Resident memory after 100K prompt | **42.84 GiB** on pre-trim W2 build (folded-head W2 in final testing) |
| Post-pressure memory recovery | Within the 2 % recovery bar |

## Troubleshooting {#troubleshooting}

### `ragon-serve.exe` refuses to start on a 32 GiB machine

Hosts with 32 GiB cannot hold Windows 11, the 27B weights and an active KV cache safely. `ragon-serve.exe` exits with status `3` and prints one plain sentence naming the installed memory, the host reserve and what the model needs. Install without `-Role node` to use the machine as a client connected to another node.

### Smart App Control blocks the installer or `ragon-serve.exe`

Until Windows code signing is in place, Windows 11 Smart App Control blocks unsigned executables. Turn Smart App Control off in Windows Security on a machine where you test the Windows build, or keep Windows as a browser client against `ragon web` on another node.

### An image request fails with an HTTP 400 error

The HIP backend in 0.9.10 serves text and structured JSON requests only, and answers image attachments with an HTTP 400 error (`"images are not supported on the HIP backend"`).

### Check the Windows node service

```powershell
sc.exe query ragon-node
ragon server status
ragon audit egress
```

## Related pages

- [System requirements](../get-started/system-requirements.md)
- [Will it run on your machine?](../get-started/will-it-run.md)
- [Installation](../get-started/installation.md)
- [Linux on AMD Ryzen AI Max](amd-linux.md)
- [Node troubleshooting](troubleshooting.md)
