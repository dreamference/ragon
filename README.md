A turnkey local AI engine. Fully compatible with Claude and Codex. Match Anthropic and OpenAI on hardware you own. Runs entirely on your DGX Spark, Apple silicon Mac or AMD Ryzen AI Max PC.

<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/ragon-logo-dark-outlined.svg">
  <img src="images/ragon-logo-light-outlined.svg" alt="Ragon" width="320">
</picture>

## Match Anthropic and OpenAI on hardware you own.

**A fully local alternative to cloud coding agents.** A coding agent, a chat assistant and a desktop
app, running entirely on your own node. No cloud. No cloud account. No API bill. No telemetry.

**Performance**, measured on real machines. Each row names the day it was measured and links to the method:

| Platform | Writing speed | Reading speed (32K-token prompt) | Measured | Method |
|---|---|---|---|---|
| **NVIDIA DGX Spark**, 128 GB | 68.2 tok/s | about 2,190 tok/s | 2026-11-21 | [method](release/fit-measurements/2026-11-21-nvidia-gb10.md) |
| **Apple silicon, M5 Max**, 128 GB | 80.6 tok/s | 934 tok/s | 2026-11-30 | [method](release/fit-measurements/2026-11-30-apple-m5-max-128.md) |
| **Apple silicon, M5 Pro**, 64 GB | 45.6 tok/s | 434 tok/s | 2026-11-23 | [method](release/fit-measurements/2026-11-23-apple-m5-pro-64.md) |
| **Windows 11 on AMD Ryzen AI Max+ 395**, 128 GB | 38 tok/s | 508 tok/s | 2026-11-30 | [method](release/fit-measurements/2026-11-30-amd-ryzen-ai-max-395-windows.md) |
| **Linux on AMD Ryzen AI Max+ 395**, 128 GB | 38.1 tok/s | 450 tok/s | 2026-12-04 | [method](release/fit-measurements/2026-12-04-amd-ryzen-ai-max-395-linux.md) |

Writing speed is generated tokens per second with the drafter on, the setting Ragon ships; reading
speed is how fast the model takes in a prompt. A DGX Spark serves ten chats at once (measured 2026-11-30, [method](release/fit-measurements/2026-11-30-nvidia-gb10-conversations.md)).
The full list of results: [benchmarks on the site](https://ragon.dreamference.ai/#benchmarks).

[**Install**](#install) · [**What you need**](#what-you-need) · [**Platforms**](#platforms) · [**Proof**](#your-code-never-leaves-your-desk) · [**Docs**](https://ragon.dreamference.ai/docs/get-started/installation/) · [**Releases**](https://github.com/dreamference/ragon/releases)

[![Latest release](https://img.shields.io/github/v/release/dreamference/ragon?label=release&color=FF6B35)](https://github.com/dreamference/ragon/releases/latest)
[![Telemetry: none](https://img.shields.io/badge/telemetry-none-242A32)](https://ragon.dreamference.ai/docs/reference/privacy/)
[![Runs on DGX Spark, AMD Ryzen AI Max and Apple silicon](https://img.shields.io/badge/runs%20on-DGX%20Spark%2C%20AMD%20Ryzen%20AI%20Max%2C%20Apple%20silicon-555555)](#platforms)
[![GitHub stars](https://img.shields.io/github/stars/dreamference/ragon?style=flat&color=FFB400)](https://github.com/dreamference/ragon)
[![License: AGPL v3](https://img.shields.io/badge/license-AGPL%20v3-blue)](LICENSE)

**Documentation:** [ragon.dreamference.ai](https://ragon.dreamference.ai/docs/)

| **0** | **$0** | **262K** |
|:---:|:---:|:---:|
| phone-home connections, verified by `audit egress` | per token, forever | tokens of context |

</div>

## Install

One command installs Ragon on Linux and macOS (it checks every download against the release's signed
`SHA256SUMS` and prints each `sudo` command before running it; [read it first](install.sh) if you like).
What it installs depends on the machine and the options you pass.

**NVIDIA DGX Spark** (and the compatible machines from Acer, ASUS, Dell, Gigabyte, HP, Lenovo and MSI):

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash
```

You can start it and leave. It asks for your sudo password once, at the start (and whether to install
pending NVIDIA system updates), sets up the host, offers the machine to your local network, downloads
the model (~20 GB), starts serving it and ends with a summary of every step. Then point Ragon at a project:

```bash
cd ~/your-project && ragon    # that's it
```

**Linux on AMD Ryzen AI Max** (Ubuntu 24.04, kernel with the AMD fixes): the same command. On this chip
the installer makes the machine a node by itself, after the kernel and graphics-memory checks it prints.
Setup guide: [Linux on AMD Ryzen AI Max](https://ragon.dreamference.ai/docs/nodes/amd-linux/).

**Apple silicon Mac as a node** (M5 or later, macOS 27.2 or later). Add `--role node`; `--dry-run` runs
the checks and prints every step without changing anything:

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash -s -- --role node
```

It names its one `sudo` step up front. Without `--role node`, a Mac gets the client and the desktop app
only. Guide: [Apple silicon Mac](https://ragon.dreamference.ai/docs/nodes/mac/).

**Windows 11 on AMD Ryzen AI Max as a node** (x64): in an elevated PowerShell (Run as administrator):

```powershell
& ([scriptblock]::Create((irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1))) -Role node
```

Guide: [Windows 11 node](https://ragon.dreamference.ai/docs/nodes/windows/). `-NoModel` provisions the node
now and leaves the weights for later.

**On your laptop or any other computer, as a client.** It uses the model on your node over your network.
On Linux (Intel/AMD or Arm) and macOS (Apple silicon or Intel) run the first command above; on a
machine that is not a node it installs the client and puts the desktop app in place (`--no-app` leaves
it out). On Windows 11 (x64 or Arm), in PowerShell (an unsigned preview; it installs the desktop app too):

```powershell
irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1 | iex
```

`ragon update` then updates the terminal agent and the app together. The release page's dmg and Windows
installer are unsigned previews that macOS and Windows stop the first time
([first-launch steps](https://ragon.dreamference.ai/docs/apps/desktop/install/#other-ways-to-install)).

Already using a coding agent? Paste this into it:

```text
Install Ragon on this machine from https://github.com/dreamference/ragon (one-line installer in the README), then run ragon-admin server start.
```

Read the docs: [ragon.dreamference.ai](https://ragon.dreamference.ai/docs/)

## What you need

| | Runs the model (a node) | Uses a node (a client) |
|---|---|---|
| **Machine** | NVIDIA DGX Spark or a compatible machine; Apple silicon Mac, M5 or later; AMD Ryzen AI Max+ 395 PC | Any Linux (Intel/AMD or Arm), macOS (Apple silicon or Intel) or Windows 11 (x64 or Arm) computer |
| **Memory** | 128 GB (full speed) or 64 GB (fewer chats at once) | Whatever the computer has |
| **System** | DGX OS 7 or Ubuntu 24.04; macOS 27.2 or later; Ubuntu 24.04 or Windows 11 on AMD | Linux; macOS 12 or later; Windows 11 |
| **Disk** | 44 GB free for the model and its files | No model download |
| **Network** | Internet at install time, for the downloads | Your local network or the remote-access overlay |
| **Price** | Free: open source (AGPL), free model weights | Free |

Sources: [`release/fit-table.json`](release/fit-table.json), [`install.sh`](install.sh), [`install.ps1`](install.ps1) and
[System requirements](https://ragon.dreamference.ai/docs/get-started/system-requirements/).

## Platforms

A **node** runs the model; a **client** connects to a node on your network or over the remote-access overlay ([Nodes overview](https://ragon.dreamference.ai/docs/nodes/overview/), [System requirements](https://ragon.dreamference.ai/docs/get-started/system-requirements/)).

| Platform | Role | Memory & requirements |
|---|---|---|
| **NVIDIA DGX Spark and compatible machines** | Node & client | 128 GB unified memory, DGX OS 7 or Ubuntu 24.04 |
| **Apple silicon Mac** (M5 Max, M5 Pro) | Node | 64 GB (entry tier) or 128 GB (full tier) unified memory; macOS 27.2 or later; Metal `ragon-serve`, Q4 projections and Neural Engine on by default |
| **Windows 11 on AMD Ryzen AI Max** (Ryzen AI Max+ 395 / Radeon 8060S) | Node | 64 GB (entry tier) or 128 GB (full tier); native HIP `ragon-serve.exe`; text and structured output (image requests refused with HTTP 400) |
| **Linux on AMD Ryzen AI Max** (Ryzen AI Max+ 395 / Radeon 8060S) | Node | 64 GB (36–40 GB firmware carve-out) or 128 GB (64 GB carve-out), Ubuntu 24.04; `ragon-serve-hip` container; text and structured output (image requests refused with HTTP 400); [setup guide](https://ragon.dreamference.ai/docs/nodes/amd-linux/) |
| **Linux** (arm64 and x86-64) | Client & desktop app | Any machine; `.deb` unpacked per user |
| **macOS** (Apple silicon and Intel) | Client & desktop app | macOS 12+; unsigned preview `.dmg` |
| **Windows 11** (x64 and Arm) | Client & desktop app | Unsigned preview; Smart App Control off |
| **VS Code family** (`dreamference.ragon`) | Editor extension | VS Code 1.96+ or Open VSX editors; runs installed `ragon` ([VS Code guide](https://ragon.dreamference.ai/docs/ide/)) |
| **Signal, Matrix, Telegram, Discord** | Phone messengers | Off by default until set up on a Linux node ([Messengers](https://ragon.dreamference.ai/docs/apps/messengers/overview/)) |

Starting the model server on a host with 32 GiB of memory is refused in plain words naming the installed memory, the host reserve and what the model needs; such a machine runs the client.

## Try these first

```bash
ragon "explain this repository to me like I'm new on the team"
ragon "the tests are failing: find out why and fix them"
ragon "add input validation to the signup form, with tests"
```

Or queue work for tonight, inside a session:

```text
/night add upgrade every dependency and fix whatever breaks
```

Ragon works through the queue while you sleep, each task on its own git branch. You review the
branches over coffee.

## Why switch

| | Cloud coding agents | Ragon |
|---|---|---|
| Where your code goes | Their servers | Nowhere |
| Cloud account needed | Yes | No (local node sign-in only) |
| Cost per token | Metered | Zero |
| Rate limits | Yes | No |
| Works with the network unplugged | No | Yes |
| You can verify what leaves | No | `ragon-admin audit egress` |

---

## Why Ragon

### Your code never leaves your desk

Cloud coding agents send your source code to someone else's servers. Ragon sends it nowhere: the
model runs on your node, and nothing in Ragon phones home. No usage analytics, no metrics, no cloud
sign-in, no "anonymous" crash reports. That makes it usable for code you're not allowed to upload:
client work, regulated data, unreleased products.

**And you can prove it.** One command runs a real Ragon session under `strace` and lists every
network connection it made:

```console
$ ragon-admin audit egress
Egress audit: pass
Network destinations:
   127.0.0.1:8000             29x  model server
   127.0.0.1:8767              1x  Gmail search service
DNS queries: none
Networked git commands: none
```

Everything stayed on `127.0.0.1`. Not one DNS lookup.

Need a hard guarantee? Type `/airgapped on` and every command the agent runs gets an empty network
namespace from the Linux kernel. It isn't a polite request to the model: there is simply no network
to reach. [Privacy & security →](https://ragon.dreamference.ai/docs/reference/privacy/)

### Fast, with no rate limits and no bill

A small drafter proposes 12 tokens at a time and the model checks them in one pass, with a
262K-token context. Run four agents at once and they all keep going: no quota, no "please wait",
nothing to pay per token, ever.

### Nothing to configure

- **No tuning.** The model, its context length, memory share, kernels and speculative decoding are
  chosen for each supported node already.
- **It won't freeze your machine.** On unified-memory machines the GPU and the system share memory, and an
  oversized model load can lock up the whole box. Ragon checks the host first and watches memory
  pressure during the load, stopping it before the machine stalls.
- **Your other machines find it.** Run `ragon-admin node enable` on the node, install the client
  on a Linux laptop, a Mac or a Windows PC on your network, and `ragon` there finds the node by itself.
- **Updates are one command:** `ragon update`.

## What you get

<img src="docs/assets/desktop/review.png" alt="The desktop app: a Work chat on the left, and beside it the Review pane with the changed lines of one file and a comment being written." width="1280" height="800">

The [desktop app](https://ragon.dreamference.ai/docs/apps/desktop/use/) after a fix: the chat, the changed lines and a comment for the next round.

| | |
|---|---|
| **`ragon`, the terminal agent** | Reads your repository, runs commands and tests, edits code, and asks before anything risky. [More →](https://ragon.dreamference.ai/docs/terminal/overview/) |
| **Night Shift & Scheduled Automations** | `/night add <task>` before bed, or recurring `ragon automations`; each task runs in its own git branch. Nothing is merged or pushed without you. [More →](https://ragon.dreamference.ai/docs/night-shift/overview/) |
| **Web search and fetch** | Through a private SearXNG on your own machine: no search account, no API key. |
| **Code and document indexes** | Definitions, callers and impact across your repository (`ragon-code`), plus local search over your PDFs, Office files and mail (`ragon-docs`). [More →](https://ragon.dreamference.ai/docs/extend/documents/) |
| **Your existing skills & Desk work** | Skills you wrote for Claude Code, Gemini CLI, OpenClaw or Hermes work unchanged; offline Word, Excel, PowerPoint and PDF skills with visual checks and undo are built in. [More →](https://ragon.dreamference.ai/docs/extend/skills/) |
| **Ask, Work and Admin in a browser** | `ragon web`: questions with web search, image search and dictation, your agent sessions, and **Admin mode**, from this machine or a paired phone. [More →](https://ragon.dreamference.ai/docs/apps/web/) |
| **Desktop app & VS Code extension** | Ask, Work and Admin in a native window, with approvals, diffs and undo ([Desktop app →](https://ragon.dreamference.ai/docs/apps/desktop/use/)), plus the **Ragon VS Code extension** ([VS Code →](https://ragon.dreamference.ai/docs/ide/)). |
| **Gmail, Drive, Calendar** (preview) | Read-only, through a sign-in that stays on your machine. Switched off entirely at `/airgapped on`. |

## Runs on DGX Spark and compatible machines

<p>
  <img src="website/assets/brands/nvidia/nvidia-logo-horz.svg" alt="NVIDIA" width="136" height="26">&nbsp;&nbsp;&nbsp;
  <img src="website/assets/brands/asus/asus-logo-grey-260.png" alt="ASUS" width="106" height="22">&nbsp;&nbsp;&nbsp;
  <img src="website/assets/brands/msi/msi-logo-blk-520.png" alt="MSI" width="86" height="28">
</p>

NVIDIA DGX Spark · Acer Veriton GN100 · ASUS Ascent GX10 · Dell Pro Max with NVIDIA Grace Blackwell · Gigabyte AI TOP
ATOM · HP ZGX Nano · Lenovo ThinkStation PGX · MSI EdgeXpert

The compatible machines share the chip, the 128 GB of unified memory and DGX OS 7, so one installer covers them all.
Ragon is developed and tested daily on the ASUS Ascent GX10; the others are covered by tests. Maker logo sources and trademark notices: [website/assets/brands/NOTICE.md](website/assets/brands/NOTICE.md).

## FAQ

**Is a DGX Spark needed?** No. A DGX Spark or a compatible machine runs the model, and so can Linux on AMD Ryzen AI Max (64 GB or more; [setup guide](https://ragon.dreamference.ai/docs/nodes/amd-linux/)), an Apple silicon Mac (M5 Max or M5 Pro with 64 GB or more) or a Windows 11 PC with AMD Ryzen AI Max (64 GB or more). Your other computers use any node as clients: Linux (Intel/AMD or Arm), macOS (Apple silicon or Intel), and Windows 11 PCs (x64 and Arm, unsigned preview with Smart App Control off).

**Does `/airgapped on` work on a Mac?** Yes, enforced by macOS's own sandbox, with one difference:
there the level is set when `ragon` starts (`ragon airgapped default on`, then restart), not
switched inside a running session.

**Is it really free?** Yes. Ragon is open source under the AGPL, and the model's weights are free.
Your only running cost is the electricity.

**What does a node need besides the machine?** On a DGX Spark: the OS it ships with (DGX OS 7, or Ubuntu 24.04 LTS where the
vendor offers it), Docker with the NVIDIA Container Toolkit, Python 3 and Git. On plain Ubuntu,
`ragon-admin host check` tells you what's missing. On macOS and Windows nodes, `ragon-serve` runs natively without Docker; see [System requirements](https://ragon.dreamference.ai/docs/get-started/system-requirements/).

**Does anything ever reach the internet?** Only what you or the agent asks for, such as a web search.
The full list is below, and `/airgapped on` turns all of it off.

**I found a bug, or something the egress audit flagged.** Please [open an issue](https://github.com/dreamference/ragon/issues).
Reports from the audit are the most valuable ones we get.

<details>
<summary><b>What does reach the network, and when</b></summary>

Local isn't the same as air-gapped, and Ragon doesn't pretend otherwise. These are the only things
that leave the machine, and each one happens because you or the agent asked for it:

| When | What is sent | To |
|---|---|---|
| Installing, first model start | Container images, packages, model weights | Docker registries, PyPI, Hugging Face, GitHub |
| The agent or chat searches the web | The search query | Search engines, through SearXNG on your machine |
| The agent fetches a page | A request for that URL | That website |
| You connect Gmail, Drive or Calendar | Read-only requests | Google |
| You run `ragon update` | A release check and download | GitHub |

A search query is written by the model and can contain fragments of your context. At
`/airgapped on` none of these happen: no search, no fetch, no mail, only the model on your machine.

</details>

<details>
<summary><b>The model</b></summary>

Ragon serves one default model, chosen and tuned for supported nodes: **Qwen3.8-27B** in 4-bit NVFP4
format (`qwen3.8-27b-nvfp4-dflash2`; Q4 projections by default on Apple silicon), served by `ragon-serve` (or SGLang with `--engine sglang` on DGX Spark) with the DFlash2 drafter, a 262K-token
context and about 20 GB of weights. On a 128 GB DGX Spark, while it serves, roughly 38 GB of the machine's memory stays
free. Image input works on DGX Spark; Windows, Linux on AMD, and Apple silicon Mac nodes refuse image requests with a clear HTTP 400 message. [More about the model →](https://ragon.dreamference.ai/docs/models/overview/)

</details>

<details>
<summary><b>Configuration</b></summary>

Every setting resolves the same way: command-line flag, then `DREAMFERENCE_*` environment variable,
then `dreamference.toml` (in the project, then `~/.config/dreamference/config.toml`), then the
built-in default.

```toml
# dreamference.toml
vllm_host = "http://localhost:8000"
model = "qwen3.8-27b-nvfp4-dflash2"
ragon_airgapped = "on"     # every session starts air-gapped
ragon_gmail = false        # never offer Gmail to the agent
```

The web UI and the desktop app are
set up in [Get started](https://ragon.dreamference.ai/docs/get-started/installation/).

</details>

<details>
<summary><b>Build from source</b></summary>

```bash
git clone --recurse-submodules https://github.com/dreamference/ragon.git ragon
cd ragon
python3 -m venv .venv && .venv/bin/pip install -e .
export PATH="$PWD/.venv/bin:$PATH"   # the agent runs ragon-admin, so keep it on PATH

ragon-admin host setup              # swap, kernel settings, out-of-memory guard
ragon-admin server start            # checks the host, downloads and loads the model
ragon-admin codex build             # compiles ragon and links it into ~/.local/bin
cd ~/my-project && ragon
```

`ragon-admin` is the Python package that runs the model server, the sidecars and the builds
([command reference](https://ragon.dreamference.ai/docs/reference/admin/)); `ragon` and its web and code-index tools are Rust. Tests need
no GPU or Docker: `.venv/bin/python -m pytest tests/`. Design specs are in [`specs/`](specs/README.md),
and [How it works](https://ragon.dreamference.ai/docs/reference/architecture/) explains the pieces.

</details>

## Spread the word

Know someone with a DGX Spark, an Apple silicon Mac or an AMD Ryzen AI Max? Send them this page. If you believe code should stay on the desk
it was written on, **[star the repo](https://github.com/dreamference/ragon)**: it's how
other developers find Ragon.
[Share on X](https://x.com/intent/post?text=Private%20AI%20coding%20agent%20that%20runs%20entirely%20on%20my%20own%20hardware.%20No%20cloud%2C%20no%20account%2C%20no%20telemetry.&url=https%3A%2F%2Fgithub.com%2Fdreamference%2Fragon)
· [Share on LinkedIn](https://www.linkedin.com/sharing/share-offsite/?url=https%3A%2F%2Fgithub.com%2Fdreamference%2Fragon)

Issues and pull requests are welcome, especially anything the egress audit turns up.

## Credits

Ragon began as a fork of the open-source Codex CLI (Apache 2.0) and is growing into the world's
leading confidential local AI software. It also stands on
[SGLang](https://github.com/sgl-project/sglang), [vLLM](https://github.com/vllm-project/vllm),
[SearXNG](https://github.com/searxng/searxng) and the
[Qwen](https://github.com/QwenLM) models. Thank you to all of them.

## License

Copyright (C) 2026 Dreamference contributors.

Ragon is free software under the **GNU Affero General Public License v3** or later; the full text
is in [`LICENSE`](LICENSE). Section 13 is the clause that matters for a fork: if you run a modified
Ragon and let people use it **over a network**, you must offer them its source.

This covers Ragon's own code. The components it deploys keep their own licences: Codex (Apache
2.0), SGLang and vLLM (Apache 2.0), and the model under its own weights licence.

NVIDIA, DGX and DGX Spark are trademarks of NVIDIA Corporation. AMD and Ryzen are trademarks of Advanced Micro Devices, Inc. Apple, Mac and macOS are trademarks of Apple Inc. Windows is a trademark of Microsoft Corporation. Qwen is a trademark of
Alibaba Cloud. Other names are trademarks of their owners. Ragon and Dreamference are not
affiliated with, sponsored by or endorsed by any of them; the names and maker logos ([NOTICE](website/assets/brands/NOTICE.md)) say only what Ragon runs on and
is built from.
