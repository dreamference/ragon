---
title: "Ragon and Codex: what is the difference?"
description: Ragon is a fork of OpenAI Codex that runs on your own hardware. See what differs.
---

# Ragon and Codex: what is the difference?

This page shows what changes when you use Ragon in place of OpenAI's Codex.

Ragon is an OpenAI Codex fork that runs entirely on a desk-side NVIDIA DGX Spark (or a compatible machine), with no cloud. It is open source under the AGPL. Codex is OpenAI's coding agent. [Codex repository](https://github.com/openai/codex)

This page is written by the Ragon project, which builds Ragon.

Sources checked on 2026-12-22. Next review due 2027-03-22.

| Topic | Ragon | Codex |
| --- | --- | --- |
| Where the model runs | On your own node, ready after install. [Models](https://ragon.dreamference.ai/docs/models/overview/) | On OpenAI's service by default. The CLI can also use a local provider you set up yourself, with `--oss`. [Advanced configuration](https://learn.chatgpt.com/codex/config-file/config-advanced) |
| Where you use it | Terminal, desktop app, browser, paired phone and messengers. [Apps](https://ragon.dreamference.ai/docs/apps/overview/) | Terminal, editor extension, desktop app and a cloud agent on the web. [Codex repository](https://github.com/openai/codex) |
| What you pay | No subscription. The software is free and you supply the hardware. [Ragon overview](https://ragon.dreamference.ai/docs/) | A ChatGPT plan, or an API key billed by use. [Pricing](https://learn.chatgpt.com/codex/pricing) |
| Source code | AGPL. [Ragon repository](https://github.com/dreamference/ragon) | The CLI is open source under Apache-2.0. [Codex repository](https://github.com/openai/codex) |
| Sandbox | Codex's sandbox modes, plus an air-gapped mode for agent commands. [Privacy and security](https://ragon.dreamference.ai/docs/reference/privacy/) | Read-only, workspace-write and full-access modes. [Sandboxing](https://learn.chatgpt.com/codex/sandboxing) |

## What is the same

Ragon is built from Codex, so the terminal session, approvals and sandbox modes work as you know them.

## What Ragon changes

Cloud-only features are removed, hidden or pointed at your own node. The full list is in [what Ragon removes](../terminal/overview.md#what-ragon-removes).

## Which should you pick

- Pick Codex if you want OpenAI's models, its cloud agent, or no hardware of your own.
- Pick Ragon if your code must be processed on your own hardware, or you want the model server set up for you.

Ragon serves an open 27B model by default. Do not expect it to match the largest cloud models on the hardest tasks. [Benchmarks](../reference/benchmarks.md)

## Try Ragon

[Check whether your machine can run it](../get-started/will-it-run.md), then [install it](../get-started/installation.md).
