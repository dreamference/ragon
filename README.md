Ragon is an OpenAI Codex fork that runs entirely on a desk-side NVIDIA DGX Spark (or a compatible machine), with no cloud.

<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/ragon-logo-dark-outlined.svg">
  <img src="images/ragon-logo-light-outlined.svg" alt="Ragon" width="320">
</picture>

## Frontier AI on hardware you own. Fully compatible with Claude and OpenAI.

**A fully local alternative to cloud coding agents.** A coding agent, a chat assistant and a desktop
app, running entirely on your own node. No cloud. No cloud account. No API bill. No telemetry.

**Performance**, measured on real machines ([full table, methods and dates](https://ragon.dreamference.ai/#benchmarks)):

| Platform | Writing speed | Reading and first token | Fork | Context |
|---|---|---|---|---|
| **DGX Spark** | 54.6 tok/s one chat (SGLang 44.1; 0.9.7); **89.1 tok/s** across 4 chats (0.9.10) | 0.24 s back in a 100K-token conversation (0.9.10) | 0.483 s for 8 forks of a 10K prompt (SGLang 0.606 s) | 262K tokens |
| **Linux on AMD Ryzen AI Max** | 45.8 tok/s (0.9.10) | 450 tok/s reading a 32K prompt (0.9.10) | - | - |
| **Windows on AMD Ryzen AI Max** | 41.9 tok/s one chat; 58.4 tok/s across 2 chats (0.9.10) | 507 tok/s reading a 32K prompt (0.9.10) | - | - |
| **Apple silicon, M5 Max 128 GB** | 103.1 tok/s (0.9.10) | 934 tok/s reading a 32K prompt (0.9.10) | - | - |
| **Apple silicon, M5 Pro 64 GB** | 63.9 tok/s (0.9.10) | 0.691 s first token with 4 chats at once (0.9.10) | - | - |


[**Install**](#install) · [**Platforms**](#platforms) · [**What is new in 0.9.10**](#what-is-new-in-0910) · [**Proof**](#your-code-never-leaves-your-desk) · [**Docs**](https://ragon.dreamference.ai/docs/get-started/installation/) · [**Releases**](https://github.com/dreamference/ragon/releases)

[![Latest release](https://img.shields.io/github/v/release/dreamference/ragon?label=release&color=FF6B35)](https://github.com/dreamference/ragon/releases/latest)
[![Telemetry: none](https://img.shields.io/badge/telemetry-none-242A32)](https://ragon.dreamference.ai/docs/reference/privacy/)
[![Runs on DGX Spark and compatible machines](https://img.shields.io/badge/runs%20on-DGX%20Spark%20and%20compatible%20machines-555555)](#runs-on-dgx-spark-and-compatible-machines)
[![GitHub stars](https://img.shields.io/github/stars/dreamference/ragon?style=flat&color=FFB400)](https://github.com/dreamference/ragon/stargazers)
[![License: AGPL v3](https://img.shields.io/badge/license-AGPL%20v3-blue)](LICENSE)

**Documentation:** [ragon.dreamference.ai](https://ragon.dreamference.ai/docs/)

| **0** | **$0** | **262K** |
|:---:|:---:|:---:|
| phone-home connections, verified by `audit egress` | per token, forever | tokens of context |

</div>

## Install

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash
```

On a DGX Spark you can start it and leave: it asks for your sudo password once, at the start (and
whether to install pending NVIDIA system updates), then sets up the host, offers the machine to your
local network, downloads the model (~20 GB) and starts serving it, and ends with a summary of every
step. Then point Ragon at a project:

```bash
cd ~/your-project && ragon    # that's it
```

> **Release status:** 0.9.10.1 was released in December 2026 and the release installer installs it; it adds the Apple silicon Mac and Windows 11 nodes to 0.9.10.

Works today on the **NVIDIA DGX Spark** and compatible machines from Acer, ASUS, Dell, Gigabyte, HP, Lenovo
and MSI. The script verifies every download against the release's signed `SHA256SUMS` and prints each `sudo`
command before running it. [Read it first](install.sh) if you like.

**On your laptop:** run the same one-liner on a Linux laptop (Intel/AMD or Arm) or a Mac (Apple
silicon or Intel). It installs the client, which uses the model on your node over your network, and puts the desktop app in place (`--no-app` leaves it out; the Linux `amd64` desktop package is **New in 0.9.10**). On Windows 11, in PowerShell (an unsigned preview; it installs the desktop app too):

```powershell
irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1 | iex
```

`ragon update` then updates the terminal agent and the app together.
Other ways to install: the release page's dmg and Windows installer are unsigned previews that
macOS and Windows stop the first time ([first-launch steps](https://ragon.dreamference.ai/docs/apps/desktop/install/#other-ways-to-install)).

**More node platforms** (**New in 0.9.10** — released in December 2026): Ragon 0.9.10 serves the model on **Linux on AMD Ryzen AI Max** (64 GB or more; [setup guide](https://ragon.dreamference.ai/docs/nodes/amd-linux/)); the **Apple silicon Mac node** (M5 Max and M5 Pro, 64 GB or more) and the **Windows 11 node on AMD Ryzen AI Max** (64 GB or more) are available from 0.9.10.1 (December 2026). Before installing, run the offline fit check ([Will it run on your machine?](https://ragon.dreamference.ai/docs/get-started/will-it-run/)).

Already using a coding agent? Paste this into it:

```text
Install Ragon on this DGX Spark from https://github.com/dreamference/ragon (one-line installer in the README), then run ragon-admin server start.
```

Read the docs: [ragon.dreamference.ai](https://ragon.dreamference.ai/docs/)

## Platforms

A **node** runs the model; a **client** connects to a node on your network or over the remote-access overlay ([Nodes overview](https://ragon.dreamference.ai/docs/nodes/overview/), [System requirements](https://ragon.dreamference.ai/docs/get-started/system-requirements/)).

| Platform | Role | Memory & requirements | Status |
|---|---|---|---|
| **NVIDIA DGX Spark and compatible machines** | Node & client | 128 GB unified memory, DGX OS 7 or Ubuntu 24.04 | Available in 0.9.9.2 |
| **Apple silicon Mac** (M5 Max, M5 Pro) | Node | 64 GB (entry tier) or 128 GB (full tier) unified memory; Metal `ragon-serve`, Q4 projections and Neural Engine on by default; image input arrives in 0.9.11 | From 0.9.10.1 |
| **Windows 11 on AMD Ryzen AI Max** (Ryzen AI Max+ 395 / Radeon 8060S) | Node | 64 GB (entry tier) or 128 GB (full tier); `install.ps1 -Role node`; native HIP `ragon-serve.exe`; text and structured output (image requests refused with HTTP 400) | From 0.9.10.1 |
| **Linux on AMD Ryzen AI Max** (Ryzen AI Max+ 395 / Radeon 8060S) | Node | 64 GB (36–40 GB firmware carve-out) or 128 GB (64 GB carve-out), Ubuntu 24.04; `install.sh --role node`; `ragon-serve-hip` container; text and structured output (image requests refused with HTTP 400) | **New in 0.9.10** ([setup guide](https://ragon.dreamference.ai/docs/nodes/amd-linux/), in final testing) |
| **Linux** (arm64 and x86-64) | Client & desktop app | Any machine; `.deb` unpacked per user (`amd64` desktop `.deb` **New in 0.9.10**) | Client in 0.9.9.2; `amd64` desktop **New in 0.9.10** |
| **macOS** (Apple silicon and Intel) | Client & desktop app | macOS 12+; unsigned preview `.dmg` | Available in 0.9.9.2 |
| **Windows 11** (x64 and Arm) | Client & desktop app | Unsigned preview; Smart App Control off | Available in 0.9.9.2 |
| **VS Code family** (`dreamference.ragon`) | Editor extension | VS Code 1.96+ or Open VSX editors; runs installed `ragon` | **New in 0.9.10** ([VS Code guide](https://ragon.dreamference.ai/docs/ide/)) |
| **Signal, Matrix, Telegram, Discord** | Phone messengers | Off by default until set up on a Linux node | Available in 0.9.9.2 ([Messengers](https://ragon.dreamference.ai/docs/apps/messengers/overview/)) |

Machines with **32 GiB** of memory can run the client today; starting the model server on a 32 GiB host is refused in plain words naming the installed memory, the host reserve and what the model needs (**New in 0.9.10**).

## What is new in 0.9.10

0.9.10 was released in December 2026. Every feature below that is not in 0.9.9.2 is marked **New in 0.9.10** across the documentation:

- **More node platforms** (**New in 0.9.10**): Linux on AMD Ryzen AI Max joins the NVIDIA DGX Spark (Apple silicon Mac, M5 Max and M5 Pro with Q4 projections by default, and Windows 11 on AMD Ryzen AI Max join in 0.9.10.1), with `fit.sh` / `fit.ps1` pre-install hardware checks and plain-words refusal on 32 GiB hosts.
- **Engine advances** (**New in 0.9.10**): paged KV cache by default (up to 262,144 tokens; 196,608 per session in the default setup), global prefix sharing per adapter/scope, copy-on-write true fork, structured JSON schema output on DGX Spark, Windows and Linux on AMD (in final testing on Mac), single-session scratch trimming, and opt-in `--auto-prefix` (off by default in 0.9.10).
- **Admin mode in `ragon web` and the desktop app** (**New in 0.9.10**): a third view (**Ask / Work / Admin**) for `admin` accounts, with fleet dashboard cards and charts, durable jobs, node and account management, model server controls, sidecars and the air-gap switch, TLS certificate and key inventory, host checks and scrubbed support bundles, Forge cards, Labs and developer checks.
- **Advisor (preview, in development):** a second model on a paired two-box setup that Ragon asks for advice after a failure. One page for what it is, what you need, setup and limits: [docs/dev/advisor.md](docs/dev/advisor.md). No figures yet.
- **VS Code extension, Scheduled Automations and Desk work** (**New in 0.9.10**): the `dreamference.ragon` VS Code extension (`ragon ide install`), RFC 5545 scheduled automations (`ragon automations`, unifying Night Shift under one scheduler and inbox), offline Word/Excel/PowerPoint/PDF skills with visual page checks and full undo (`ragon desk check`, `ragon desk undo`), and a controlled browser tool (`ragon browser`).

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

| | |
|---|---|
| **`ragon`, the terminal agent** | Reads your repository, runs commands and tests, edits code, and asks before anything risky. [More →](https://ragon.dreamference.ai/docs/terminal/overview/) |
| **Night Shift & Scheduled Automations** | `/night add <task>` before bed, or recurring `ragon automations` (**New in 0.9.10**); each task runs in its own git branch. Nothing is merged or pushed without you. [More →](https://ragon.dreamference.ai/docs/night-shift/overview/) |
| **Web search and fetch** | Through a private SearXNG on your own machine: no search account, no API key. |
| **Code and document indexes** | Definitions, callers and impact across your repository (`ragon-code`), plus local search over your PDFs, Office files and mail (`ragon-docs`). [More →](https://ragon.dreamference.ai/docs/extend/documents/) |
| **Your existing skills & Desk work** | Skills you wrote for Claude Code, Gemini CLI, OpenClaw or Hermes work unchanged; **New in 0.9.10** adds offline Word, Excel, PowerPoint and PDF skills with visual checks and undo. [More →](https://ragon.dreamference.ai/docs/extend/skills/) |
| **Ask, Work and Admin in a browser** | `ragon web`: questions with web search, image search and dictation, your agent sessions, and **Admin mode** (**New in 0.9.10**), from this machine or a paired phone. [More →](https://ragon.dreamference.ai/docs/apps/web/) |
| **Desktop app & VS Code extension** | Ask, Work and Admin in a native window, with approvals, diffs and undo ([Desktop app →](https://ragon.dreamference.ai/docs/apps/desktop/use/)), plus the **Ragon VS Code extension** (**New in 0.9.10**, [VS Code →](https://ragon.dreamference.ai/docs/ide/)). |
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

**Is a DGX Spark needed?** A DGX Spark or a compatible machine runs the model. **New in 0.9.10** (released in December 2026): Linux on AMD Ryzen AI Max (64 GB or more; [setup guide](https://ragon.dreamference.ai/docs/nodes/amd-linux/)) can also run the model as a node. An Apple silicon Mac (M5 Max or M5 Pro with 64 GB or more) or a Windows 11 PC with AMD Ryzen AI Max (64 GB or more) can run it as a node from 0.9.10.1 (December 2026). Your other computers use any node as clients: Linux (Intel/AMD or Arm), macOS (Apple silicon or Intel), and Windows 11 PCs (x64 and Arm, unsigned preview with Smart App Control off).

**Does `/airgapped on` work on a Mac?** Yes, enforced by macOS's own sandbox, with one difference:
there the level is set when `ragon` starts (`ragon airgapped default on`, then restart), not
switched inside a running session.

**Is it really free?** Yes. Ragon is open source under the AGPL, and the model's weights are free.
Your only running cost is the electricity.

**What does a node need besides the machine?** On a DGX Spark: the OS it ships with (DGX OS 7, or Ubuntu 24.04 LTS where the
vendor offers it), Docker with the NVIDIA Container Toolkit, Python 3 and Git. On plain Ubuntu,
`ragon-admin host check` tells you what's missing. On macOS and Windows nodes (from 0.9.10.1), `ragon-serve` runs natively without Docker; see [System requirements](https://ragon.dreamference.ai/docs/get-started/system-requirements/).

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
format (`qwen3.8-27b-nvfp4-dflash2`; Q4 projections by default on Apple silicon in 0.9.10), served by `ragon-serve` (or SGLang with `--engine sglang` on DGX Spark) with the DFlash2 drafter, a 262K-token
context and about 20 GB of weights. On a 128 GB DGX Spark, while it serves, roughly 38 GB of the machine's memory stays
free. Image input works on DGX Spark; in 0.9.10, Windows, Linux on AMD, and Apple silicon Mac nodes refuse image requests with a clear HTTP 400 message (Mac image input arrives in 0.9.11). [More about the model →](https://ragon.dreamference.ai/docs/models/overview/)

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

The same model server also drives Cline, Continue and OpenHands:
`ragon-admin run --agent cline "add type hints to utils.py"`. The web UI and the desktop app are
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
it was written on, **[star the repo](https://github.com/dreamference/ragon/stargazers)**: it's how
other developers find Ragon.
[Share on X](https://x.com/intent/post?text=Private%20AI%20coding%20agent%20that%20runs%20entirely%20on%20my%20DGX%20Spark.%20No%20cloud%2C%20no%20account%2C%20no%20telemetry.&url=https%3A%2F%2Fgithub.com%2Fdreamference%2Fragon)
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
