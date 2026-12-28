<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../../images/ragon-logo-dark-outlined.svg">
    <img src="../../images/ragon-logo-light-outlined.svg" alt="Ragon" width="280">
  </picture>
</p>

# Match Anthropic and OpenAI on hardware you own.

Ragon is a coding agent and chat assistant, in a terminal or in an app with its own window. It reads and edits your project and runs tests. The model runs on a computer you control, called a node. Work on the node itself, or connect to it from another computer on your network.

It is for developers who own, or plan to run, a DGX Spark, an AMD Ryzen AI Max+ 395 PC or an Apple silicon computer, and who do not want to send their code to a cloud.

[**Install**](#install) | [**Star Ragon on GitHub**](https://github.com/dreamference/ragon)

## Why Ragon

- **No cloud account.** You sign in to your own node. No per-token fee and no usage telemetry. [Privacy details](https://ragon.dreamference.ai/docs/reference/privacy/).
- **Web search is optional.** When you or the agent asks for a search, the query goes to a search engine and can include text from your project.
- **Block the network for agent commands.** On Linux, enter `/airgapped on`. On macOS, run `ragon airgapped default on` in a terminal, then restart Ragon.
- **Check the connections.** On a Linux node with `strace` installed, `ragon-admin audit egress` shows which network destinations a test session contacted.
- **Open source, free weights.** Ragon is licensed under AGPL v3. Its default model is Qwen3.8-27B, and the weights are free to download.

## Install

To run the model, choose your node below. Already have a node? Go to the client commands. Plan for 44 GB of free disk on a node; a Linux or macOS node downloads about 20 GB of model weights.

Node setup needs administrator access. You can [read the Linux and macOS installer](https://github.com/dreamference/ragon/releases/latest/download/install.sh) first.

### Node: DGX Spark or a compatible 128 GB system

On DGX Spark, use DGX OS 7 or supported Ubuntu 24.04 with Docker and the NVIDIA Container Toolkit. For a 128 GB AMD Ryzen AI Max+ 395 PC on Ubuntu 24.04, follow the [AMD setup guide](https://ragon.dreamference.ai/docs/nodes/amd-linux/) to reserve graphics memory and check the kernel and Docker Engine before running the same command.

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash
```

When the installer reports that the server started, open a terminal in your project and run `ragon`:

```bash
cd your-project && ragon
```

If the machine does not qualify as a node, the installer can install the client only, so read its summary.

### Node: Apple silicon computer with M5 or later

macOS 27.2 or later and the Apple Command Line Tools (`xcode-select --install`). Add `--dry-run` after `--role node` to preview the steps.

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash -s -- --role node
```

### Node: Windows 11 with AMD Ryzen AI Max+ 395 (64 GB or more)

Unsigned preview: Smart App Control must be off. Run in PowerShell opened as administrator. A new Windows node gets its model weights from a Linux Ragon node ([Windows node guide](https://ragon.dreamference.ai/docs/nodes/windows/)).

```powershell
& ([scriptblock]::Create((irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1))) -Role node
```

### Client: Linux or macOS

Linux (x86-64 or Arm64), or macOS 12 or later:

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash -s -- --role client
```

### Client: Windows 11

Unsigned preview: Smart App Control must be off.

```powershell
irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1 | iex
```

Details: [what your machine needs](https://ragon.dreamference.ai/docs/get-started/system-requirements/) and the [install guide](https://ragon.dreamference.ai/docs/get-started/installation/).

## Measured speeds

| Machine | Writing speed | Reading speed (32K-token prompt) | Measured | Method |
|---|---|---|---|---|
| NVIDIA DGX Spark, 128 GB | 68.2 tok/s | about 2,190 tok/s | 2026-11-21 | [method](../../release/fit-measurements/2026-11-21-nvidia-gb10.md) |
| Apple silicon M5 Max, 128 GB | 80.6 tok/s | 934 tok/s | 2026-11-30 | [method](../../release/fit-measurements/2026-11-30-apple-m5-max-128.md) |
| Apple silicon M5 Pro, 64 GB | 45.6 tok/s | 434 tok/s | 2026-11-23 | [method](../../release/fit-measurements/2026-11-23-apple-m5-pro-64.md) |
| Windows 11 on AMD Ryzen AI Max+ 395, 128 GB | 38 tok/s | 508 tok/s | 2026-11-30 | [method](../../release/fit-measurements/2026-11-30-amd-ryzen-ai-max-395-windows.md) |
| Linux on AMD Ryzen AI Max+ 395, 128 GB | 38.1 tok/s | 450 tok/s | 2026-12-04 | [method](../../release/fit-measurements/2026-12-04-amd-ryzen-ai-max-395-linux.md) |

Writing speed counts generated tokens per second. Reading speed measures how quickly the model processes the prompt. Each method link describes the machine's workload.

## What you can do with it

- **Terminal agent.** It edits files and runs commands and tests under your sandbox and approval settings. The model supports up to 262,144 tokens of context; what a session gets depends on your node's configuration.
- **Night Shift.** Enable it on your Linux node, then queue a task with `/night add`. Each local task leaves a branch for you to review and merge.
- **Chats and images.** A 128 GB DGX Spark served ten simultaneous conversations in the [2026-11-30 test](../../release/fit-measurements/2026-11-30-nvidia-gb10-conversations.md). Image input to the model works on DGX Spark; AMD and Apple silicon nodes take text and code.
- **Your skills.** Ragon reads eligible `SKILL.md` instructions from Claude Code, Gemini CLI, OpenClaw and Hermes. `ragon skill list` shows which are available.

## Star Ragon on GitHub

Want to find Ragon again when your hardware is ready? Open [dreamference/ragon](https://github.com/dreamference/ragon) and select **Star**.

[Ragon sends nothing](https://ragon.dreamference.ai/en/privacy/)

---

NVIDIA, DGX and DGX Spark are trademarks of NVIDIA Corporation. AMD and Ryzen are trademarks of Advanced Micro Devices, Inc. Apple, Mac and macOS are trademarks of Apple Inc. Windows is a trademark of Microsoft Corporation. Ragon is not affiliated with or endorsed by any of them.
