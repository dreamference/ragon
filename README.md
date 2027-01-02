A turnkey local AI engine. Fully compatible with Claude and Codex. Match Anthropic and OpenAI on hardware you own. Runs entirely on your DGX Spark, Apple silicon Mac or AMD Ryzen AI Max PC.

API support varies by endpoint and field. See the [compatibility table](https://ragon.dreamference.ai/docs/reference/claude-api/) for supported requests and known gaps.

<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/ragon-logo-dark-outlined.svg">
  <img src="images/ragon-logo-light-outlined.svg" alt="Ragon" width="320">
</picture>

<a href="https://github.com/dreamference/ragon/releases/latest"><img src="images/readme/badge-release.svg" alt="Latest release"></a>
<a href="LICENSE"><img src="images/readme/badge-licence.svg" alt="Licence: AGPL-3.0-or-later"></a>
<a href="https://ragon.dreamference.ai/docs/get-started/system-requirements/"><img src="images/readme/badge-platforms.svg" alt="Platforms: DGX Spark, macOS, Windows, Linux"></a>

# Match Anthropic and OpenAI on hardware you own.

<!-- demo-clip -->

**Ragon runs AI on your own machine, with no cloud account.**

Runs on DGX Spark, Linux and Windows 11 on AMD Ryzen AI Max, and Apple silicon Mac. Connect from Mac, Windows or Linux.

**[Star this repository](https://github.com/dreamference/ragon)** to keep it on your list for new releases and to help others find it.

<a href="https://ragon.dreamference.ai/docs/get-started/installation/"><img src="images/readme/install.svg" alt="Install" height="40"></a>&nbsp;
<a href="https://ragon.dreamference.ai/docs/get-started/system-requirements/"><img src="images/readme/check-machine.svg" alt="Check if your machine can run Ragon" height="40"></a>&nbsp;
<a href="https://ragon.dreamference.ai/#hero-demo"><img src="images/readme/live-demo.svg" alt="Live demo" height="40"></a>

<img src="images/readme/plate-nvidia.svg" alt="NVIDIA" width="128" height="72">
<img src="images/readme/plate-asus.svg" alt="ASUS" width="128" height="72">
<img src="images/readme/plate-msi.svg" alt="MSI" width="128" height="72">
<img src="images/readme/plate-dell.svg" alt="Dell" width="128" height="72">
<img src="images/readme/plate-acer.svg" alt="Acer" width="128" height="72">
<img src="images/readme/plate-gigabyte.svg" alt="GIGABYTE" width="128" height="72"><br>
<img src="images/readme/plate-hp.svg" alt="HP" width="128" height="72">
<img src="images/readme/plate-lenovo.svg" alt="Lenovo" width="128" height="72">
<img src="images/readme/plate-apple.svg" alt="Apple" width="128" height="72">
<img src="images/readme/plate-amd.svg" alt="AMD" width="128" height="72">
<img src="images/readme/plate-acemagic.svg" alt="ACEMAGIC" width="128" height="72">
<img src="images/readme/plate-bosgame.svg" alt="BOSGAME" width="128" height="72">

**Documentation:** [ragon.dreamference.ai](https://ragon.dreamference.ai/docs/) · [Read the whitepaper (PDF)](https://dreamference.ai/papers/ragon.pdf)

</div>

<!-- readme-install:begin -->
## Install

macOS and Linux

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash
```

Windows 11 via PowerShell

```powershell
irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1 | iex
```

On DGX Spark and supported Linux machines with AMD Ryzen AI Max, the first command installs the node (the server and model). On other machines, these commands install the client, which connects to a node. For an Apple silicon Mac or a Windows 11 PC, see the [node installation instructions](https://ragon.dreamference.ai/docs/get-started/installation/). Windows builds are a preview and are unsigned, so Smart App Control must be off.
<!-- readme-install:end -->

macOS and Linux

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/fit.sh | sh
```

Windows via PowerShell

```powershell
irm https://github.com/dreamference/ragon/releases/latest/download/fit.ps1 | iex
```

These commands only check your machine; they install nothing. To install, use the command on the install page: [Install](https://ragon.dreamference.ai/docs/get-started/installation/)

| Chip and memory | Tier | Fit check: reading | Fit check: writing | Conversations at once | Source date |
|---|---|---|---|---|---|
| **NVIDIA DGX Spark**<br>128 GB · Linux | Full node | 2190 tok/s measured | 68.2 tok/s measured | 3 by default, 10 measured with paging | 2026-11-21, 2026-11-30 |
| **Apple M5**<br>128 GB · macOS 27.2+<br><sub>With Q4 projections on by default, short-answer writing reaches 103.1 tok/s (measured 6 December 2026). No image input yet.</sub> | Full node | 934 tok/s measured | 80.6 tok/s measured | 4 estimated | 2026-11-30 |
| **Apple M5**<br>64 GB · macOS 27.2+ | Entry node | 434 tok/s measured | 45.6 tok/s measured | 2 estimated | 2026-11-23 |
| **AMD Ryzen AI Max+ 395**<br>128 GB · Windows<br><sub>Reads and writes 1.6 to 2.0 times as fast as a general local runner on the same machine; warm load is 5.63 s and 32K idle memory is 24.74 GiB (measured 6 December 2026).</sub> | Full node | 508 tok/s measured | 38 tok/s measured | not measured yet | 2026-11-30 |
| **AMD Ryzen AI Max+ 395**<br>128 GB · Linux | Full node | 450 tok/s measured | 38.1 tok/s measured | 3 estimated | 2026-12-04 |
| **AMD Ryzen AI Max+ 395**<br>64 GB · Windows | Entry node | 508 tok/s estimated | 38 tok/s estimated | 2 estimated | 2026-11-30 |

## Measured on our machines

Speed and coding-task results for each supported machine, with the method linked beside every figure. The coding-task figure compares configurations on our machines; it is not a leaderboard score.

| Machine | Speed (tokens per second) | Coding tasks resolved |
|---|---|---|
| **DGX Spark** | 4 streams **89.1 tok/s**<br>ragon-serve **54.6 tok/s**<br>SGLang **44.1 tok/s**<br><sub>89.1 tok/s across 4 concurrent streams, paged KV up to 10 sessions, 0.24 s 100K idle return and 0.483 s 8-way fork at 10K (measured 6 December 2026). Single-stream warm decode: 54.6 vs 44.1 tok/s (2026-11-17). [Method](https://ragon.dreamference.ai/docs/reference/benchmarks/)</sub> | **241 / 357**<br><sub>SWE-bench Verified, 357 tasks in 4 slices (2026-11-17; spread 232 to 248). Compares configurations on this machine, not a leaderboard score. [Method](https://ragon.dreamference.ai/docs/reference/swe-bench-history/)</sub> |
| **Linux on AMD Ryzen AI Max (Strix Halo)** | ragon-serve **45.8 tok/s**<br><sub>45.8 tok/s decode, 450 tok/s 32K prompt read, 1.95 s warm load and 24.1 GiB idle memory at 32K on 128 GB Ubuntu 24.04 (measured 6 December 2026). [Method](https://ragon.dreamference.ai/docs/nodes/amd-linux/)</sub> | <sub>Coding-task results for this machine are not published yet. [Method](release/fit-measurements/2026-12-04-amd-ryzen-ai-max-395-linux.md)</sub> |
| **Windows 11 on AMD Ryzen AI Max (Strix Halo)** | ragon-serve **41.9 tok/s**<br><sub>41.9 tok/s single-stream decode (37.9 tok/s 400-token write, 58.4 tok/s across 2 streams), 507 tok/s 32K read, 5.63 s warm load and 24.74 GiB idle memory at 32K on 128 GB (measured 6 December 2026). [Method](release/fit-measurements/2026-11-30-amd-ryzen-ai-max-395-windows.md)</sub> | <sub>1.6 to 2.0 times the read and write speed of a general local runner on the same machine. [Method](release/fit-measurements/2026-11-30-amd-ryzen-ai-max-395-windows.md)</sub> |
| **Apple silicon Mac (M5 Max and M5 Pro)** | M5 Max, 128 GB memory **103.1 tok/s**<br>M5 Pro, 64 GB memory **63.9 tok/s**<br><sub>Full support on macOS 27.2+ with Q4 projections and Neural Engine on by default; short-answer write above, 934 tok/s 32K read on M5 Max, 0.691 s 4-stream first token on M5 Pro (measured 6 December 2026). [Method](release/fit-measurements/2026-11-30-apple-m5-max-128.md)</sub> | **28 / 39**<br><sub>Q4 quality check on M5 Max (measured 6 December 2026). No image input yet. [Method](release/fit-measurements/2026-11-30-apple-m5-max-128.md)</sub> |

<sub>--auto-prefix is off by default. On DGX Spark, SGLang is ahead on 4-stream first token and warm turns served (2026-11-17). [Method](specs/DREAMFERENCE_RELEASE_0.9.7.md)</sub>

## From a failing test to a reviewed change in your repository.

Ask Ragon to trace a bug, run the tests and show the diff. The model and your checkout stay on your machine.

### Fast, with no rate limits and no bill

Run 4 agents at once; paged KV holds up to 10 sessions with true fork and JSON-schema structured output.

Each has its own session. [Docs: models](https://ragon.dreamference.ai/docs/models/overview/)

89.1 tok/s · 4 concurrent streams on DGX Spark (measured 6 December 2026)

### By default, no telemetry leaves the machine

Your code stays on the node.

Inspect the network destinations yourself. [Docs: privacy](https://ragon.dreamference.ai/docs/reference/privacy/)

```console
$ ragon-admin audit egress
Egress audit: pass
Network destinations:
   none
Route lookups (UDP connect, nothing sent): none
```

### Night Shift

Queue tasks before bed.

Review each branch in the morning; scheduled automations also run recurring tasks on separate branches. [Docs: Night Shift](https://ragon.dreamference.ai/docs/night-shift/overview/)

### Web search and fetch

Search the web and read a result.

Air-gapped mode blocks both tools. [Docs: web](https://ragon.dreamference.ai/docs/apps/web/)

### A code index

Find a symbol in your checkout.

Open its definition and callers. [Docs: the terminal agent](https://ragon.dreamference.ai/docs/terminal/overview/)

### Desktop app

Review a proposed file change.

Inspect the diff before you approve it; Admin mode manages nodes, models, accounts and the air gap. [Docs: desktop](https://ragon.dreamference.ai/docs/apps/desktop/use/)

## Threads, side-by-side diffs and commits in one window

Keep projects and conversations on the left, comment on lines and stage or revert hunks or files on the right, and commit or push from the same screen. [Docs: desktop](https://ragon.dreamference.ai/docs/apps/desktop/use/)

<img src="docs/assets/desktop/review.png" alt="A desktop window with a list of sessions and a diff" width="1280" height="800">

## Everything in the docs

From the first install to running your own node, the guides cover each part of the system.

| Start | Use | Run | Build |
|---|---|---|---|
| [Get started](https://ragon.dreamference.ai/docs/get-started/installation/) | [Terminal agent](https://ragon.dreamference.ai/docs/terminal/overview/) | [Night Shift](https://ragon.dreamference.ai/docs/night-shift/overview/) | [Architecture](https://ragon.dreamference.ai/docs/reference/architecture/) |
| [Accounts](https://ragon.dreamference.ai/docs/nodes/accounts/) | [Web UI](https://ragon.dreamference.ai/docs/apps/web/) | [ragon-admin](https://ragon.dreamference.ai/docs/reference/admin/) | [Benchmarks](https://ragon.dreamference.ai/docs/reference/benchmarks/) |
| [Desktop app](https://ragon.dreamference.ai/docs/apps/desktop/use/) | [Your documents](https://ragon.dreamference.ai/docs/extend/documents/) | [Models](https://ragon.dreamference.ai/docs/models/overview/) | [SWE-bench history](https://ragon.dreamference.ai/docs/reference/swe-bench-history/) |
| [Privacy and security](https://ragon.dreamference.ai/docs/reference/privacy/) | [Phone messengers](https://ragon.dreamference.ai/docs/apps/messengers/overview/) | [Node monitoring](https://ragon.dreamference.ai/docs/nodes/monitoring/) | [Roadmap](https://ragon.dreamference.ai/docs/community/roadmap/) |
|  | [Away from home](https://ragon.dreamference.ai/docs/nodes/remote/) |  |  |

## 5 ways to use Ragon

ragon reads your code, runs commands and tests, and makes changes in your repository, asking before anything risky. Its model runs on your machine.

Guides: [Desktop app ↗](https://ragon.dreamference.ai/docs/apps/desktop/use/) · [Web UI ↗](https://ragon.dreamference.ai/docs/apps/web/)

### Terminal agent

Workflows in the terminal

```bash
# Start an agent: connects to the local model, then starts the agent session.
ragon

# A single answer: runs a single turn against the model and prints the answer.
ragon exec "Reply with the single word: ready"

# First run: writes the config, indexes the folder and runs the 4 first-run steps in order.
ragon-admin init

# Pause the night: holds the model for 1 hour so you can work; night resume hands it back to the benchmark.
ragon-admin night pause
```

### Web UI

Ask and Work in a browser with ragon web: questions with web search, image search and dictation, and agent sessions on your projects, all answered by the same local model. Admin mode manages nodes, models, accounts and the air gap.

### Desktop app

The same Ask and Work in a window of its own, with approvals, diffs and undo for agent sessions. Admin mode, document skills and file attachments in Work.

### Phone messenger

Send a question from your phone through a messenger you turn on yourself, paired per account; Admin shows bridge and node notices. Every messenger is off until you set it up.

### Another computer

Your other computers on Linux, macOS and Windows 11 can use the model on your DGX Spark, AMD Ryzen AI Max (Linux or Windows 11) or Apple silicon Mac node on your local network.

## Use it from your editor

Ragon works with the editors you already use.

- VS Code
- JetBrains. The JetBrains plugin is off by default: [guide](https://ragon.dreamference.ai/docs/ide-jetbrains/)<br>
  <a href="https://www.jetbrains.com/"><picture><source media="(prefers-color-scheme: dark)" srcset="website/assets/brands/jetbrains/jetbrains-mono-white.svg"><img src="website/assets/brands/jetbrains/jetbrains.svg" alt="JetBrains" width="149" height="32"></picture></a><br>
  <sub>Copyright © 2026 JetBrains s.r.o. JetBrains and the JetBrains logo are trademarks of JetBrains s.r.o.</sub>

```bash
cd ~/my-project
ragon
```

The extensions work with Ragon on this machine. Start Ragon in your project folder: the agent edits your checkout in place, so your editor shows every change at once.

The Ragon extension for VS Code adds a Ragon panel to the editor: your threads, diffs you accept or decline, and approvals. Install it from Open VSX, or offline from the .vsix file on the GitHub release. It uses the ragon already installed on your machine, sends no telemetry and connects only to your machine and your node.

[Install the VS Code extension](https://ragon.dreamference.ai/docs/ide/)

## Install on your platform

Each platform has its own section on the install page, with the command, what happens next and the first command to run.

Read the docs: [ragon.dreamference.ai](https://ragon.dreamference.ai/docs/)

| NVIDIA DGX Spark node | Linux client · AMD node | Mac client · Mac node | Windows 11 client · AMD node |
|:---:|:---:|:---:|:---:|
| <a href="https://ragon.dreamference.ai/docs/get-started/installation/#install-node"><img src="images/readme/install.svg" alt="Install" height="32"></a> | <a href="https://ragon.dreamference.ai/docs/get-started/installation/#install-linux"><img src="images/readme/install.svg" alt="Install" height="32"></a> | <a href="https://ragon.dreamference.ai/docs/get-started/installation/#install-macos"><img src="images/readme/install.svg" alt="Install" height="32"></a> | <a href="https://ragon.dreamference.ai/docs/get-started/installation/#install-windows"><img src="images/readme/install.svg" alt="Install" height="32"></a> |

### Four node platforms

64 GB unified memory runs an entry node; 128 GB runs a full node. On Linux and Windows, physical 32 GB machines are refused at start with a plain message in GiB (use client mode instead). An Apple M5 Mac with 32 GB can still be installed by hand (install.sh --role node), for one short conversation at a time, and starts with a small-memory warning, unless macOS reports no memory size or not even one short session fits in the available memory. AMD and Apple silicon nodes serve text and code only and refuse image requests.

- NVIDIA DGX Spark (128 GB unified memory, Linux, text and image input)
- Apple silicon Mac (M2 or later with 48 GB or more; by hand on M5 from 32 GB; full speed on M5; macOS 27.2+)
- Windows 11 on AMD Ryzen AI Max (Strix Halo, 64 GB or 128 GB)
- Linux on AMD Ryzen AI Max (Strix Halo, 64 GB or 128 GB, Ubuntu 24.04)

### DGX Spark and compatible machines

These machines share the DGX Spark design: the same chip and 128 GB of unified memory.

- NVIDIA DGX Spark
- Acer Veriton GN100
- ASUS Ascent GX10
- Dell Pro Max with NVIDIA Grace Blackwell
- Gigabyte AI TOP ATOM
- HP ZGX Nano
- Lenovo ThinkStation PGX
- MSI EdgeXpert

## Your code stays on your desk.

The egress check, audit egress, counts the node's outbound connections, and the count is zero.

| **0** | **262K** | **$0** |
|:---:|:---:|:---:|
| phone-home connections | tokens of context at most | per token |

<!-- comparison:begin -->

## Compared with other coding agents

Each cell about another product quotes that product's own public documentation, read on 2026-12-01. Where the page does not settle a fact, the cell says so.

|  | Ragon | Claude Code | Codex |
|---|---|---|---|
| Where the model runs | On your own machine, with no cloud. | The app runs locally and sends data over the network to the model. [Source](https://code.claude.com/docs/en/data-usage) | The CLI runs locally on your computer; see source for the model. [Source](https://github.com/openai/codex) |
| What leaves your machine | Nothing: the audit counts 0 outbound connections. [Source](https://ragon.dreamference.ai/docs/reference/privacy/) | All prompts and model outputs, over TLS; usage metrics and error reports are described in the source. [Source](https://code.claude.com/docs/en/data-usage) | See source. [Source](https://developers.openai.com/codex/auth) |
| Account needed | No cloud account; accounts stay on your node. | A Pro, Max, Ultra, Team, Enterprise or Console account. [Source](https://code.claude.com/docs/en/setup) | Sign-in with a ChatGPT plan, or an API key. [Source](https://github.com/openai/codex) |
| Cost model | No per-token charge; the cost is the machine and its power. | Charged by API token consumption; subscription plans are listed in the source. [Source](https://code.claude.com/docs/en/costs) | Included in ChatGPT plans, with API-key use billed at API rates; see source. [Source](https://developers.openai.com/codex/pricing) |
| Works offline | Yes, it runs entirely on your machine. | No: an internet connection is required. [Source](https://code.claude.com/docs/en/setup) | See source. [Source](https://developers.openai.com/codex/cli) |
| Open source | Yes, GNU Affero General Public License v3 or later. [Source](LICENSE) | See source. [Source](https://github.com/anthropics/claude-code) | The repository is licensed under Apache-2.0. [Source](https://github.com/openai/codex) |
| Platforms | DGX Spark, Linux on AMD Ryzen AI Max, Apple silicon Macs and Windows 11 on AMD Ryzen AI Max; clients on Linux, Mac and Windows 11. | macOS 13.0+, Windows 10 1809+, Ubuntu 20.04+, Debian 10+, Alpine 3.19+. [Source](https://code.claude.com/docs/en/setup) | Install instructions for macOS, Linux and Windows. [Source](https://developers.openai.com/codex/cli) |

<!-- comparison:end -->

## FAQ

<details>
<summary><b>Do I need a DGX Spark?</b></summary>

A DGX Spark runs the model. Ragon also runs the model on Linux with AMD Ryzen AI Max (64 GB or 128 GB); physical 32 GB machines are refused with a plain message in GiB. Apple silicon Macs (M2 or later with 48 GB or more; by hand on M5 from 32 GB; full speed on M5) and Windows 11 with AMD Ryzen AI Max (Strix Halo, 64 GB or 128 GB) can run the model too. Any Linux, macOS or Windows 11 computer can connect as a client (Windows uses [the PowerShell install script](install.ps1)).

</details>

<details>
<summary><b>Does it really cost nothing?</b></summary>

Nothing for the program or for the model. Ragon is open source under the AGPL ([read the LICENSE on GitHub](LICENSE)), and the model's weights are free to use. You pay for the machine and the electricity it uses.

</details>

<details>
<summary><b>What do I need besides the machine?</b></summary>

On DGX Spark: DGX OS 7 or Ubuntu 24.04, Docker with the NVIDIA Container Toolkit, Python 3 and Git. On Linux with AMD Ryzen AI Max, Ubuntu 24.04 with the firmware GPU memory carve-out and Docker. On Apple silicon Macs, macOS 27.2 or later; on Windows 11 with AMD Ryzen AI Max, PowerShell (no Docker needed). `ragon-admin host check` tells you what is missing.

</details>

<details>
<summary><b>Does anything ever go out to the internet?</b></summary>

Only what you or the helper ask for: a web search through a search service that runs on your own machine, and the downloads on first use. With `/airgapped on`, the agent's sandboxed commands have no network, and web search and page fetch are off. It does not turn off everything: [see what the air gap does not cover](https://ragon.dreamference.ai/docs/reference/privacy/#air-gapped-sessions).

</details>

<details>
<summary><b>Which model does it run?</b></summary>

Qwen3.8-27B, served by the ragon-serve engine, with a small guessing helper called a drafter (NVFP4 on DGX Spark; HIP on AMD Ryzen AI Max; Metal with Q4 projections and the Neural Engine on by default on Apple silicon). Paged KV, true fork and JSON-schema structured output are built in, and `--auto-prefix` is off by default. AMD and Apple silicon nodes refuse image input.

</details>

<details>
<summary><b>Can I use a laptop as a client?</b></summary>

Yes. Enable the node on your DGX Spark, AMD Ryzen AI Max (Linux or Windows 11) or Apple silicon Mac, install the client on your laptop and pair the two on your local network.

</details>

<details>
<summary><b>Can I use Ragon from a browser?</b></summary>

Run `ragon web start` and `ragon web open` on your machine to open Ask and Work in your browser; Admin mode is in the same browser interface for node administrators.

</details>

<details>
<summary><b>How do Ask and Work differ?</b></summary>

Use Ask for questions. Use Work to run an agent in a project, review its changes and respond when it requests approval (Work includes document skills and file attachments, and Admin manages nodes, models, accounts and backups).

</details>

<details>
<summary><b>What happens to overnight changes?</b></summary>

Night Shift works on a separate branch; open `/night report` in the morning, review the result and choose whether to apply it. Scheduled automations (`ragon automations`) also run recurring tasks on their own branches without merging or pushing.

</details>

<details>
<summary><b>Can I keep a session offline?</b></summary>

Use the air-gap switch in Admin or turn on the air gap from the terminal to block network access for sandboxed commands and switch off the built-in web tools. On Linux and Windows, enter `/airgapped on` in a session. Windows requires a working elevated sandbox. On a Mac, run `ragon airgapped default on` and start Ragon again, because the level is set when it starts.

</details>

<details>
<summary><b>Where can I inspect the source?</b></summary>

The launcher, the agent tools and the desktop interface are in the [Ragon repository](https://github.com/dreamference/ragon).

</details>

<!-- comparison:begin -->

## How it compares

Compare where each tool runs, how its software is licensed and what its project documents about network use.

|  | Ragon | Ollama | LM Studio | llama.cpp |
|---|---|---|---|---|
| Licence | AGPL-3.0-or-later | MIT | not stated (app licence not established) | MIT |
| Where it runs | on your machine | locally or in the cloud | natively local | locally and in the cloud |
| Phone-home connections | 0, verified by audit egress | not stated | not stated | not stated |

Sources

- Ollama: [github.com/ollama/ollama](https://github.com/ollama/ollama) (MIT licence); [ollama.com](https://ollama.com) (homepage wording).
- llama.cpp: [github.com/ggml-org/llama.cpp](https://github.com/ggml-org/llama.cpp) (MIT licence); README wording.
- LM Studio: [lmstudio.ai](https://lmstudio.ai) (homepage wording "Natively local"; app licence not established).

<!-- comparison:end -->

## Ragon for companies

Ragon stays free and open source. Companies that want someone to answer can buy support.

| Plan | Price | What you get |
|---|---|---|
| Community | Free | Questions and bug reports go to the [public issue tracker](https://github.com/dreamference/ragon/issues). No reply time is promised. |
| Business | 5,000 USD a month. Billed yearly (60,000 USD a year). Up to 40 nodes. Introductory price. A node is a machine that serves the model. Users and client computers are unlimited. | Support in business hours, with a first reply within four business hours. Long-term support from the 1.0 release. Signed support agreement, security notices, and 15 months of fixes per long-term release line. A video call for serious problems. Business hours are Monday to Friday, 09:00 to 17:00 UTC. Available from the 0.9.13 release. |
| Enterprise | From 10,000 USD a month. Billed yearly (from 120,000 USD a year). Larger clusters and your own terms, agreed in writing. | One business hour for serious problems. A named engineer. A first reply within one business hour when nobody can use the node, and within four business hours for other requests. Available from the 0.9.13 release. |

The email address is on the [product site](https://ragon.dreamference.ai/#companies).

Plans, the feature table with what is planned for which release, reply times, deployment and sizing are on the [For companies page](https://ragon.dreamference.ai/en/companies/).

The company papers: [support terms](https://dreamference.ai/legal/support-terms/), [data processing](https://dreamference.ai/legal/data-processing/), [licences](https://dreamference.ai/legal/licences/) and [lifecycle](https://dreamference.ai/legal/lifecycle/).

[Read the technology whitepaper](https://dreamference.ai/papers/ragon.pdf) (PDF).

## Your code stays on your desk, and you can check that it does

<a href="https://ragon.dreamference.ai/docs/get-started/installation/"><img src="images/readme/install.svg" alt="Install" height="40"></a>&nbsp;
<a href="https://ragon.dreamference.ai/docs/get-started/installation/"><img src="images/readme/docs.svg" alt="Docs" height="40"></a>

---

Ragon by Dreamference: private AI that runs on your own hardware.

[Ragon sends no analytics or crash reports, and no telemetry by default](https://ragon.dreamference.ai/en/privacy/)

Open source under the GNU AGPL-3.0-or-later. NVIDIA, DGX and DGX Spark are trademarks of NVIDIA Corporation; other names are trademarks of their owners. Ragon and Dreamference are not connected with them. Maker logo sources and trademark notices: [NOTICE](website/assets/brands/NOTICE.md).

## Build from source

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

## License

Copyright (C) 2026 Dreamference contributors. Ragon is free software under the **GNU Affero General Public License v3** or later; see [`LICENSE`](LICENSE). The components it deploys keep their own licences. Ragon began as a fork of the open-source Codex CLI (Apache 2.0) and also stands on [SGLang](https://github.com/sgl-project/sglang), [vLLM](https://github.com/vllm-project/vllm), [SearXNG](https://github.com/searxng/searxng) and the [Qwen](https://github.com/QwenLM) models.

## Contributing and security

Issues and pull requests are welcome: see [CONTRIBUTING.md](CONTRIBUTING.md) and the [contributor licence agreement](CLA.md). To report a security problem, see [SECURITY.md](SECURITY.md).
