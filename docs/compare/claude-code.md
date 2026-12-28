---
title: "Ragon and Claude Code: what is the difference?"
description: Compare Ragon and Claude Code on where the model runs, cost, data and features.
---

# Ragon and Claude Code: what is the difference?

This page shows where Ragon and Claude Code differ, so you can pick the one that fits your work.

A turnkey local AI engine. Fully compatible with Claude and Codex. Match Anthropic and OpenAI on hardware you own. Runs entirely on your DGX Spark, Apple silicon Mac or AMD Ryzen AI Max PC. It is open source under the AGPL. API support varies by endpoint and field. See the [compatibility table](../reference/claude-api.md) for supported requests and known gaps. Claude Code is Anthropic's coding agent. [Claude Code overview](https://code.claude.com/docs/en/overview)

This page is written by the Ragon project, which builds Ragon.

Sources checked on 2026-12-22. Next review due 2027-03-22.

| Topic | Ragon | Claude Code |
| --- | --- | --- |
| Where the model runs | On your own node: a DGX Spark, a supported Mac or a supported AMD Ryzen AI Max machine. [System requirements](https://ragon.dreamference.ai/docs/get-started/system-requirements/) | On Anthropic's service, or through a cloud provider such as Amazon Bedrock or Microsoft Foundry. [Third-party integrations](https://code.claude.com/docs/en/third-party-integrations) |
| What you pay | No subscription. The software is free and you supply the hardware. [Ragon overview](https://ragon.dreamference.ai/docs/) | Most surfaces need a Claude subscription or an Anthropic Console account. [Overview](https://code.claude.com/docs/en/overview) |
| Your data | Prompts and code are processed on your node. Features such as web search send requests out. [Privacy and security](https://ragon.dreamference.ai/docs/reference/privacy/) | Prompts go to the model provider. Whether your data trains models depends on your plan and settings. [Data usage](https://code.claude.com/docs/en/data-usage) |
| Where you use it | Terminal, desktop app, browser, a phone signed in to your account and messengers. [Apps](https://ragon.dreamference.ai/docs/apps/overview/) | Terminal, VS Code, JetBrains, desktop app and web. [Overview](https://code.claude.com/docs/en/overview) |
| Sandbox | Agent commands run in a sandbox. Air-gapped mode takes their network away. [Privacy and security](https://ragon.dreamference.ai/docs/reference/privacy/) | You can turn on sandboxing for shell commands with `/sandbox`. [Sandboxing](https://code.claude.com/docs/en/sandboxing) |

## What Claude Code does well

- It works in the terminal, in VS Code and JetBrains, in a desktop app and on the web. [Overview](https://code.claude.com/docs/en/overview)
- You need no model hardware of your own. [Overview](https://code.claude.com/docs/en/overview)
- Companies can use it through the cloud provider they already have. [Third-party integrations](https://code.claude.com/docs/en/third-party-integrations)

## Which should you pick

- Pick Claude Code if you want Anthropic's models, a JetBrains plugin today, or nothing to set up and keep running.
- Pick Ragon if your code must be processed on your own hardware, or you do not want to pay per seat or per token.

Know this before you switch:

- Ragon serves an open 27B model by default. Do not expect it to match the largest cloud models on the hardest tasks. [Benchmarks](../reference/benchmarks.md)
- Claude Code cannot use a Ragon node as its model today. Support for that is coming.

## Try Ragon

[Check whether your machine can run it](../get-started/will-it-run.md), then [install it](../get-started/installation.md).
