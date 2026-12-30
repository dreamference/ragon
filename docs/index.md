---
title: What is Ragon?
hide:
  - toc
description: A turnkey local AI engine. Fully compatible with Claude and Codex. Match Anthropic and OpenAI on hardware you own. Runs entirely on your DGX Spark, Apple silicon Mac or AMD Ryzen AI Max PC.
---

# Introduction

A turnkey local AI engine. Fully compatible with Claude and Codex. Match Anthropic and OpenAI on hardware you own. Runs entirely on your DGX Spark, Apple silicon Mac or AMD Ryzen AI Max PC. It is licensed under the AGPL.

API support varies by endpoint and field. See the [compatibility table](reference/claude-api.md) for supported requests and known gaps.

[Ragon product page →](https://ragon.dreamference.ai/) · The source is on [GitHub](https://github.com/dreamference/ragon).

Your own AI coding agent. On your desk. Ragon turns a supported machine into a private AI that codes, searches and answers for you, with no cloud account, no API bill and no telemetry by default.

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

    Ask, Work and Admin in a browser (`ragon web`): questions with web search, image search and dictation, and
    agent sessions on your projects, all answered by the same local model.
    Browser sign-in needs an accounts service. With a [Mac node](nodes/mac.md#mac-node-limitations), use the primary's web UI if the Mac is paired.

-   <samp class="card-sample">ragon-app<br>Ask  ·  Work  ·  Admin</samp>

    **[Desktop app](apps/desktop/use.md)**

    ---

    `ragon-app` shows the same views in a window of its own, with approvals, diffs and undo, plus the [VS Code extension](ide.md) and Desk work for Office and PDF files.

-   <samp class="card-sample">/night list<br>ragon automations list</samp>

    **[Night Shift](night-shift/overview.md)**

    ---

    Queue tasks during the day or schedule recurring automations; each runs in its own branch, and a report waits in the morning.

-   <samp class="card-sample">ragon-admin node list<br>ragon-admin node status</samp>

    **[Nodes](nodes/overview.md)**

    ---

    Supported node platforms, local sign-in, other computers, access from away and the node's own health checks.

</div>

Ragon serves a strong open model on your own node — an NVIDIA DGX Spark, AMD Ryzen AI Max machines on Ubuntu 24.04 LTS (128 GB), Apple silicon Macs (M2 or later with 48 GB or more; by hand on M5 from 32 GB; full speed on M5; M2, M3 and M4 supported) and Windows 11 on AMD Ryzen AI Max — and puts its agent in front of it: in a terminal, in a browser, in a desktop window, in VS Code and on your phone.

## Choose where to start

| Path | Use it when | Where it runs |
|---|---|---|
| [Installation](get-started/installation.md) | You want to install Ragon on a node or client | DGX Spark, Linux AMD, Apple silicon Mac and Windows AMD nodes |
| [Will it run on your machine?](get-started/will-it-run.md) | You want to check your chip, OS and memory before installing | `fit.sh` / `fit.ps1` or [System requirements](get-started/system-requirements.md) |
| [Terminal agent](terminal/overview.md) | You work in a repository from a shell | Any node, or a Linux, Mac or Windows client |
| [Web UI](apps/web.md), [desktop app](apps/desktop/use.md) and [VS Code](ide.md) | You want Ask, Work and Admin in a window or editor | Browser, the desktop app on Linux (`ragon-app`), macOS or Windows, or VS Code |
| [Phone messengers](apps/messengers/overview.md) | You want to ask from your phone | Signal, Matrix, Telegram, Discord, KakaoTalk or WeChat, answered by your node |
| [Night Shift](night-shift/overview.md) | You want queued tasks or recurring schedules run unattended | Your node, while you are away |

New to Ragon? The [Quick start](get-started/quickstart.md) picks a path with you.

## Why Ragon

- **Confidential, and you can prove it.** Inference runs on your own node, nothing in Ragon phones
  home, and `ragon-admin audit egress` traces a real session and lists every connection it made.
  The [air gap](nodes/air-gap.md) blocks network access for commands in the agent's sandbox. See
  [Privacy & security](reference/privacy.md) for exactly what can leave the machine, and when.
- **Fast, with no rate limits.** The default model, Qwen3.8-27B with speculative decoding, runs with up to a
  262K-token context (196,608 per session in the default setup). Run several agents at once: there is no quota, no fee per token and no bill. See [Models](models/overview.md); measured results are on the [Benchmarks](reference/benchmarks.md) page.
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
