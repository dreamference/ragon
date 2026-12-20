---
title: What is Ragon?
hide:
  - toc
description: A turnkey local AI engine. Fully compatible with Claude and Codex. Match Anthropic and OpenAI on hardware you own. Runs entirely on your DGX Spark, Apple silicon Mac or AMD Ryzen AI Max PC.
---

# Introduction

A turnkey local AI engine. Fully compatible with Claude and Codex. Match Anthropic and OpenAI on hardware you own. Runs entirely on your DGX Spark, Apple silicon Mac or AMD Ryzen AI Max PC. It is licensed under the AGPL.

[Ragon product page →](https://ragon.dreamference.ai/) · The source is on [GitHub](https://github.com/dreamference/ragon).

Your own AI coding agent. On your desk. Nothing leaves. Ragon turns a supported machine into a private AI that codes, searches and answers for you, with no cloud account, no API bill and no telemetry.

!!! note "0.9.10.1 was released in December 2026"
    The release installer installs **0.9.10.1** (DGX Spark and Linux on AMD Ryzen AI Max nodes, plus Linux, macOS and Windows clients, the Windows engine package, and from 0.9.10.1 the Apple silicon Mac and Windows 11 nodes). Everything new in 0.9.10 — Linux on AMD Ryzen AI Max nodes, the Windows client and engine package, Admin mode, the VS Code extension, Scheduled Automations and Desk work — carries a <span class="new-0910">New in 0.9.10</span> badge across these docs.

## Main paths { .visually-hidden }

<div class="grid cards start-cards" markdown>

-   <samp class="card-sample">ragon-admin host check<br>ragon-admin server start</samp>

    **[Get started](get-started/quickstart.md)**

    ---

    Install a release on your node, load the model and start your first session.

-   <samp class="card-sample">cd ~/project<br>ragon</samp>

    **[Terminal agent](terminal/overview.md)**

    ---

    `ragon` reads your code, runs commands and tests, and makes changes in your repository, asking
    before anything risky. Its model is the one on your node.

-   <samp class="card-sample">ragon web start<br>ragon web open</samp>

    **[Web UI](apps/web.md)**

    ---

    Ask, Work and Admin (<span class="new-0910">New in 0.9.10</span>) in a browser (`ragon web`): questions with web search, image search and dictation, and
    agent sessions on your projects, all answered by the same local model.

-   <samp class="card-sample">ragon-app<br>Ask  ·  Work  ·  Admin</samp>

    **[Desktop app](apps/desktop/use.md)**

    ---

    `ragon-app` shows the same views in a window of its own, with approvals, diffs and undo; <span class="new-0910">New in 0.9.10</span> adds the [VS Code extension](ide.md) and Desk work for Office and PDF files.

-   <samp class="card-sample">/night list<br>ragon automations list</samp>

    **[Night Shift](night-shift/overview.md)**

    ---

    Queue tasks during the day or schedule recurring automations (<span class="new-0910">New in 0.9.10</span>); each runs in its own branch, and a report waits in the morning.

-   <samp class="card-sample">ragon-admin node list<br>ragon-admin node status</samp>

    **[Nodes](nodes/overview.md)**

    ---

    Supported node platforms, local sign-in, other computers, access from away and the node's own health checks.

</div>

Ragon serves a strong open model on your own node — an NVIDIA DGX Spark today, joined in 0.9.10 (<span class="new-0910">New in 0.9.10</span>) by AMD Ryzen AI Max machines on Ubuntu 24.04 LTS (64 GB+), with Apple silicon Macs (M5 Max and M5 Pro, 64 GB+) and Windows 11 on AMD Ryzen AI Max from 0.9.10.1 — and puts its agent in front of it: in a terminal, in a browser, in a desktop window, in VS Code and on your phone.

## Choose where to start

| Path | Use it when | Where it runs |
|---|---|---|
| [Installation](get-started/installation.md) | You want to install Ragon on a node or client | DGX Spark today; Linux AMD nodes <span class="new-0910">New in 0.9.10</span>; Mac and Windows AMD nodes from 0.9.10.1 |
| [Will it run on your machine?](get-started/will-it-run.md) | You want to check your chip, OS and memory before installing | `fit.sh` / `fit.ps1` (<span class="new-0910">New in 0.9.10</span>) or [System requirements](get-started/system-requirements.md) |
| [Terminal agent](terminal/overview.md) | You work in a repository from a shell | Any node, or a Linux, Mac or Windows client |
| [Web UI](apps/web.md), [desktop app](apps/desktop/use.md) and [VS Code](ide.md) | You want Ask, Work and Admin in a window or editor | Browser, `ragon-app` on Linux/macOS/Windows, or VS Code (<span class="new-0910">New in 0.9.10</span>) |
| [Phone messengers](apps/messengers/overview.md) | You want to ask from your phone | Signal, Matrix, Telegram or Discord, answered by your node |
| [Night Shift](night-shift/overview.md) | You want queued tasks or recurring schedules run unattended | Your node, while you are away |

New to Ragon? The [Quick start](get-started/quickstart.md) picks a path with you.

## Why Ragon

- **Confidential, and you can prove it.** Inference runs on your own node, nothing in Ragon phones
  home, and `ragon-admin audit egress` traces a real session and lists every connection it made.
  `/airgapped on` takes the network away from every command the agent runs. See
  [Privacy & security](reference/privacy.md) for exactly what can leave the machine, and when.
- **Fast, with no rate limits.** The default model, Qwen3.8-27B with speculative decoding, runs with up to a
  262K-token context (196,608 per session in the default setup). Run several agents at once: there is no quota and no bill. See [Models](models/overview.md); measured results are on the [Benchmarks](reference/benchmarks.md) page.
- **Easy and host-safe.** One installer, no tuning, and the model load is guarded so it cannot freeze the
  machine: on unified-memory machines the GPU and the system share memory, so Ragon checks the host
  before loading and watches memory pressure while it loads. See [Architecture](reference/architecture.md).

## Quick links

With Ragon installed (see [Installation](get-started/installation.md)):

```bash
ragon-admin server start     # load the model on a Linux node (several minutes the first time)
cd ~/my-project && ragon     # start the terminal agent in a repository
```

- [`ragon-admin` reference](reference/admin.md): every command around the agent.
- [Commands and flags](terminal/commands.md) of `ragon`.
- [FAQ](community/faq.md) and [Troubleshooting](terminal/troubleshooting.md).
- [Roadmap](community/roadmap.md): what is planned.
