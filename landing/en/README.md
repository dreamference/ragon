<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../../images/ragon-logo-dark-outlined.svg">
    <img src="../../images/ragon-logo-light-outlined.svg" alt="Ragon" width="280">
  </picture>
</p>

# Match Anthropic and OpenAI on hardware you own.

Ragon is a coding agent, a chat assistant and an app with its own window that runs on your own hardware.
The model runs on your own machine, so your code is read and edited there.
It is for developers who own, or plan to run, a DGX Spark, an AMD Ryzen AI Max PC or an Apple silicon computer with macOS, and who do not want to send their code to a cloud.

[**Install**](#install) | [**Star Ragon on GitHub**](https://github.com/dreamference/ragon)

## Why Ragon

- **Your code stays on your own machine.** There is no cloud account, no per-token bill and no telemetry. Details: [privacy](https://ragon.dreamference.ai/docs/reference/privacy/).
- **You can check the connections.** On a Linux machine, `ragon-admin audit egress` runs a Ragon session and lists the network connections it made.
- **You set the network level.** With `/airgapped on`, the commands the agent runs on Linux get no network. On macOS the level is chosen when ragon starts.
- **Web search goes out only when you or the agent asks for it.**
- **Open source, free weights.** Ragon is open source under the AGPL v3 and the model's weights are free. The default model is Qwen3.8-27B. The running cost is the electricity.

## Measured speeds

| Machine | Writing speed | Reading speed (32K-token prompt) | Measured | Method |
|---|---|---|---|---|
| NVIDIA DGX Spark, 128 GB | 68.2 tok/s | about 2,190 tok/s | 2026-11-21 | [method](../../release/fit-measurements/2026-11-21-nvidia-gb10.md) |
| Apple silicon M5 Max, 128 GB | 80.6 tok/s | 934 tok/s | 2026-11-30 | [method](../../release/fit-measurements/2026-11-30-apple-m5-max-128.md) |
| Apple silicon M5 Pro, 64 GB | 45.6 tok/s | 434 tok/s | 2026-11-23 | [method](../../release/fit-measurements/2026-11-23-apple-m5-pro-64.md) |
| Windows 11 on AMD Ryzen AI Max+ 395, 128 GB | 38 tok/s | 508 tok/s | 2026-11-30 | [method](../../release/fit-measurements/2026-11-30-amd-ryzen-ai-max-395-windows.md) |
| Linux on AMD Ryzen AI Max+ 395, 128 GB | 38.1 tok/s | 450 tok/s | 2026-12-04 | [method](../../release/fit-measurements/2026-12-04-amd-ryzen-ai-max-395-linux.md) |

Writing speed is generated tokens per second; reading speed is how fast the model takes in a prompt.

## Install

The machine that runs the model can be:

- an NVIDIA DGX Spark or a compatible machine;
- a PC with AMD Ryzen AI Max+ 395 on Ubuntu 24.04 or Windows 11;
- an Apple silicon computer with M5 Pro or M5 Max and macOS 27.2 or later.

That machine needs 64 GB or 128 GB of memory (64 GB serves fewer chats at once) and 44 GB of free disk.
The first install needs the internet: it downloads the model (about 20 GB).
Other computers (Linux, macOS 12 or later, Windows 11) can use that machine over your local network.
Details: [what your machine needs](https://ragon.dreamference.ai/docs/get-started/system-requirements/) and the [install guide](https://ragon.dreamference.ai/docs/get-started/installation/).

The installer prints each sudo command before running it, and you can read it first: [install.sh](../../install.sh).

### NVIDIA DGX Spark, or a Linux PC with AMD Ryzen AI Max+ 395

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash
```

After the install on a DGX Spark, you start with `cd your-project && ragon`.

### Apple silicon computer with M5 Pro or M5 Max

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash -s -- --role node
```

### Windows 11 PC with AMD Ryzen AI Max+ 395 (PowerShell opened as administrator)

```powershell
& ([scriptblock]::Create((irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1))) -Role node
```

### Windows 11 computer that only connects to such a machine (unsigned preview)

```powershell
irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1 | iex
```

## What you can do with it

- **A terminal agent.** It reads your repository, runs commands and tests, edits code, and asks before anything risky. The context is 262K tokens.
- **Night Shift.** You queue tasks before bed; each runs in its own git branch; nothing is merged or pushed without you.
- **Chats.** A DGX Spark serves 10 chats at once (measured 2026-11-30). Image input works on DGX Spark. AMD and Apple silicon machines handle text and code only.
- **Your skills.** Skills you wrote for Claude Code, Gemini CLI, OpenClaw or Hermes work unchanged.

## Star Ragon on GitHub

Ragon is open source under the AGPL v3. Star the repository: [dreamference/ragon](https://github.com/dreamference/ragon).

---

NVIDIA, DGX and DGX Spark are trademarks of NVIDIA Corporation. AMD and Ryzen are trademarks of Advanced Micro Devices, Inc. Apple, Mac and macOS are trademarks of Apple Inc. Windows is a trademark of Microsoft Corporation. Ragon is not affiliated with or endorsed by any of them.
