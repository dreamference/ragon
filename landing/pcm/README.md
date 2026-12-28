<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../../images/ragon-logo-dark-outlined.svg">
    <img src="../../images/ragon-logo-light-outlined.svg" alt="Ragon" width="280">
  </picture>
</p>

# Match Anthropic and OpenAI for hardware wey you own.

Ragon na coding agent and chat assistant wey you fit use for terminal, abi inside app wey get im own window. E dey read your project, e dey edit am, and e dey run tests. Di model dey run for computer wey you dey control; dem dey call am node. You fit work for di node itself, abi you fit connect to am from anoda computer for your network.

E dey for developers wey get, or dey plan to run, DGX Spark, AMD Ryzen AI Max+ 395 PC or Apple silicon computer, and wey no wan send dia code go any cloud.

[**Install**](#install) | [**Star Ragon for GitHub**](https://github.com/dreamference/ragon)

## Why you go choose Ragon?

- **No cloud account.** Na your own node you dey sign in to. No bill per token, and no usage telemetry. [Di privacy details](https://ragon.dreamference.ai/docs/reference/privacy/).
- **Web search na optional.** When you abi di agent ask for search, di query dey go to search engine, and e fit carry text from your project.
- **Block di network for agent commands.** For Linux, type `/airgapped on`. For macOS, run `ragon airgapped default on` for terminal, then restart Ragon.
- **Check di connections.** For Linux node wey get `strace` installed, `ragon-admin audit egress` dey show which network destinations test session bin contact.
- **Open source, free weights.** Dem license Ragon under AGPL v3. Im default model na Qwen3.8-27B, and di weights dey free to download.

<a name="install"></a>
## Install

If you wan run di model, choose your node below. You don get node already? Jump to di client commands. Plan for 44 GB of free disk for di node; Linux abi macOS node dey download about 20 GB of model weights.

To set up node, you go need administrator access. You fit [read di Linux and macOS installer](https://github.com/dreamference/ragon/releases/latest/download/install.sh) first.

### Node: DGX Spark abi 128 GB system wey dey compatible

For DGX Spark, use DGX OS 7 abi Ubuntu 24.04 wey dem support, with Docker and di NVIDIA Container Toolkit. If you get 128 GB AMD Ryzen AI Max+ 395 PC wey dey run Ubuntu 24.04, follow di [AMD setup guide](https://ragon.dreamference.ai/docs/nodes/amd-linux/) to reserve graphics memory and check di kernel and Docker Engine before you go run di same command.

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash
```

When di installer talk say di server don start, open terminal for your project and run `ragon`:

```bash
cd your-project && ragon
```

If di machine no qualify as node, di installer fit install only di client, so make you read im summary.

### Node: Apple silicon computer wey get M5 abi newer one

You go need macOS 27.2 abi newer, plus di Apple Command Line Tools (`xcode-select --install`). Add `--dry-run` after `--role node` if you wan preview di steps.

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash -s -- --role node
```

### Node: Windows 11 with AMD Ryzen AI Max+ 395 (64 GB abi more)

Dis preview, dem never sign am: Smart App Control must dey off. Run am for PowerShell wey you don open as administrator. New Windows node dey get im model weights from Linux Ragon node ([Windows node guide](https://ragon.dreamference.ai/docs/nodes/windows/)).

```powershell
& ([scriptblock]::Create((irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1))) -Role node
```

### Client: Linux abi macOS

Linux (x86-64 abi Arm64), abi macOS 12 abi newer:

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash -s -- --role client
```

### Client: Windows 11

Dis preview, dem never sign am: Smart App Control must dey off.

```powershell
irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1 | iex
```

Details: [wetin your machine need](https://ragon.dreamference.ai/docs/get-started/system-requirements/) and di [install guide](https://ragon.dreamference.ai/docs/get-started/installation/).

## Speeds wey dem measure

| Machine | Speed wey e dey write | Speed wey e dey read (32K-token prompt) | Date wey dem take measure | Method |
|---|---|---|---|---|
| NVIDIA DGX Spark, 128 GB | 68.2 tok/s | about 2190 tok/s | 2026-11-21 | [di method](../../release/fit-measurements/2026-11-21-nvidia-gb10.md) |
| Apple silicon M5 Max, 128 GB | 80.6 tok/s | 934 tok/s | 2026-11-30 | [di method](../../release/fit-measurements/2026-11-30-apple-m5-max-128.md) |
| Apple silicon M5 Pro, 64 GB | 45.6 tok/s | 434 tok/s | 2026-11-23 | [di method](../../release/fit-measurements/2026-11-23-apple-m5-pro-64.md) |
| Windows 11 on AMD Ryzen AI Max+ 395, 128 GB | 38 tok/s | 508 tok/s | 2026-11-30 | [di method](../../release/fit-measurements/2026-11-30-amd-ryzen-ai-max-395-windows.md) |
| Linux on AMD Ryzen AI Max+ 395, 128 GB | 38.1 tok/s | 450 tok/s | 2026-12-04 | [di method](../../release/fit-measurements/2026-12-04-amd-ryzen-ai-max-395-linux.md) |

Writing speed dey count how many tokens dem generate per second. Reading speed dey measure how fast di model dey process di prompt. Every method link dey describe di workload wey di machine run.

## Wetin you fit use am do

- **Terminal agent.** E dey edit files, and e dey run commands and tests under your sandbox and approval settings. Di model dey support up to 262,144 tokens of context; wetin session go get depend on di configuration of your node.
- **Night Shift.** Turn am on for your Linux node, then queue task with `/night add`. Each local task dey leave branch wey you fit review and merge.
- **Chats and images.** 128 GB DGX Spark bin serve ten conversations at di same time for di [2026-11-30 test](../../release/fit-measurements/2026-11-30-nvidia-gb10-conversations.md). Image input to di model dey work for DGX Spark; AMD and Apple silicon nodes dey take text and code.
- **Your skills.** Ragon dey read di `SKILL.md` instructions wey qualify from Claude Code, Gemini CLI, OpenClaw and Hermes. `ragon skill list` dey show di ones wey dey available.

## Star Ragon for GitHub

You wan fit find Ragon again when your hardware don ready? Open [dreamference/ragon](https://github.com/dreamference/ragon) and choose **Star**.

[Ragon no dey send anything](https://ragon.dreamference.ai/pcm/privacy/)

---

NVIDIA, DGX and DGX Spark na trademarks wey belong to NVIDIA Corporation. AMD and Ryzen na trademarks wey belong to Advanced Micro Devices, Inc. Apple, Mac and macOS na trademarks wey belong to Apple Inc. Windows na trademark wey belong to Microsoft Corporation. Ragon no get any official link with any of dem, and none of dem don endorse Ragon.
