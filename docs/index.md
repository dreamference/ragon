---
title: What is Ragon?
hide:
  - toc
description: Ragon is an open-source coding agent that runs entirely on a desk-side NVIDIA DGX Spark (or a compatible machine), with no cloud.
---

# Introduction

Ragon is an open-source coding agent that runs entirely on a desk-side NVIDIA DGX Spark (or a compatible machine), with no cloud.

[Ragon product page →](https://ragon.dreamference.ai/) · The source is on [GitHub](https://github.com/dreamference/ragon).

Your own AI coding agent. On your desk. Nothing leaves. Ragon turns an NVIDIA DGX Spark, or a compatible
machine, into a private AI that codes, searches and answers for you, with no account, no API
bill and no telemetry.

## Main paths { .visually-hidden }

<div class="grid cards start-cards" markdown>

-   <samp class="card-sample">ragon-admin host check<br>ragon-admin server start</samp>

    **[Get started](get-started/quickstart.md)**

    ---

    Install a release on a DGX Spark, load the model and start your first session.

-   <samp class="card-sample">cd ~/project<br>ragon</samp>

    **[Terminal agent](terminal/overview.md)**

    ---

    `ragon` reads your code, runs commands and tests, and makes changes in your repository, asking
    before anything risky. Its model is the one on your machine.

-   <samp class="card-sample">ragon web start<br>ragon web open</samp>

    **[Web UI](apps/web.md)**

    ---

    Ask and Work in a browser (`ragon web`): questions with web search, image search and dictation, and
    agent sessions on your projects, all answered by the same local model.

-   <samp class="card-sample">ragon-app<br>Ask  ·  Work</samp>

    **[Desktop app](apps/desktop/use.md)**

    ---

    `ragon-app` shows the same Ask and Work in a window of its own, with approvals, diffs and undo for
    agent sessions.

-   <samp class="card-sample">/night list<br>/night show &lt;id&gt;</samp>

    **[Night Shift](night-shift/overview.md)**

    ---

    Queue tasks during the day; each runs in its own branch overnight, and a report waits in the morning.

-   <samp class="card-sample">ragon-admin node list<br>ragon-admin node status</samp>

    **[Nodes](nodes/overview.md)**

    ---

    Sign-in, other computers, access from away and the node's own health checks.

</div>

Ragon serves a strong open model on one DGX Spark machine (128 GB of unified memory) and puts its
agent in front of it: in a terminal, in a browser, in a desktop window and on your phone.

## Choose where to start

| Path | Use it when | Where it runs |
|---|---|---|
| [Installation](get-started/installation.md) | You have a DGX Spark and want Ragon on it | The DGX Spark |
| [Terminal agent](terminal/overview.md) | You work in a repository from a shell | The DGX Spark, or a laptop that uses its model |
| [Web UI](apps/web.md) and [desktop app](apps/desktop/use.md) | You want Ask and Work in a window | A browser, or `ragon-app` on Linux, a Mac or Windows |
| [Phone messengers](apps/messengers/overview.md) | You want to ask from your phone | Signal, Matrix, Telegram or Discord, answered by the DGX Spark |
| [Night Shift](night-shift/overview.md) | You want queued tasks done overnight | The DGX Spark, while you are away |

New to Ragon? The [Quick start](get-started/quickstart.md) picks a path with you.

## Why Ragon

- **Confidential, and you can prove it.** Inference runs on your DGX Spark, nothing in Ragon phones
  home, and `ragon-admin audit egress` traces a real session and lists every connection it made.
  `/airgapped on` takes the network away from every command the agent runs. See
  [Privacy & security](reference/privacy.md) for exactly what can leave the machine, and when.
- **Fast, with no rate limits.** The default model, Qwen3.8-27B with speculative decoding, runs on a DGX Spark with a
  262K-token context. Run several agents at once: there is no quota and no bill. See [Models](models/overview.md); each release's measured result is on the [Benchmarks](reference/benchmarks.md) page.
- **Easy.** One installer, no tuning, and the model load is guarded so it cannot freeze the
  machine: on the DGX Spark the GPU and the system share one pool of memory, so Ragon checks the host
  before loading and watches memory pressure while it loads. See [Architecture](reference/architecture.md).

## Quick links

With Ragon installed (see [Installation](get-started/installation.md)):

```bash
ragon-admin server start     # load the model (several minutes the first time)
cd ~/my-project && ragon     # start the terminal agent in a repository
```

- [`ragon-admin` reference](reference/admin.md): every command around the agent.
- [Commands and flags](terminal/commands.md) of `ragon`.
- [FAQ](community/faq.md) and [Troubleshooting](terminal/troubleshooting.md).
- [Roadmap](community/roadmap.md): what is planned.
