---
title: "Ragon and LM Studio: what is the difference?"
description: Compare Ragon and LM Studio for local coding, model choice, and cloud access.
---

# Ragon and LM Studio: what is the difference?

This page shows whether you need a coding agent on a node of your own (Ragon) or a desktop app for trying and serving local models (LM Studio).

A turnkey local AI engine. Fully compatible with Claude and Codex. Match Anthropic and OpenAI on hardware you own. Runs entirely on your DGX Spark, Apple silicon Mac or AMD Ryzen AI Max PC. It is open source under the AGPL. API support varies by endpoint and field. See the [compatibility table](../reference/claude-api.md) for supported requests and known gaps. LM Studio is an app for downloading and running language models on your own computer, with chat, questions about documents and a local server. [Ragon overview](https://ragon.dreamference.ai/docs/), [LM Studio overview](https://lmstudio.ai/docs/app).

This page is written by the Ragon project, which builds Ragon.

Sources checked on 2026-12-22. Next review due 2027-03-22.

| Topic | Ragon | LM Studio |
| --- | --- | --- |
| Coding workflow | Ragon's terminal agent reads repository files, runs commands, and edits code. [Terminal agent](https://ragon.dreamference.ai/docs/terminal/overview/) | LM Studio documents how to connect coding agents to its local server, and its maker also offers Bionic, a separate agent app that writes code. [Integrations](https://lmstudio.ai/docs/integrations), [Bionic](https://lmstudio.ai/docs/bionic) |
| Model choice | Ragon sets up and serves its default coding model on your node. [Models](https://ragon.dreamference.ai/docs/models/overview/) | You search for and download models in the app, which runs on macOS, Windows and Linux. [App overview](https://lmstudio.ai/docs/app) |
| Cloud access | Ragon sends model prompts to your own node and offers an air-gapped mode that takes the network away from the agent's sandboxed commands. [Terminal agent](https://ragon.dreamference.ai/docs/terminal/overview/), [Privacy & security](https://ragon.dreamference.ai/docs/reference/privacy/) | Chat, documents and the local server work offline; finding and downloading models needs the internet. Bionic also offers cloud models, which need an account and paid credits. [Offline use](https://lmstudio.ai/docs/app/offline), [Plans](https://lmstudio.ai/docs/bionic/accounts-plans-and-billing) |

## What LM Studio does well

- It runs on macOS, Windows and Linux. [System requirements](https://lmstudio.ai/docs/app/system-requirements)
- Its local server offers its own API and OpenAI-compatible and Anthropic-compatible endpoints. [Developer docs](https://lmstudio.ai/docs/app/api)
- Chat, document questions and the local server keep working without a network. [Offline use](https://lmstudio.ai/docs/app/offline)
- It documents how to use it with several coding agents. [Integrations](https://lmstudio.ai/docs/integrations)

## Which should you pick

- Pick LM Studio if you want to try many models from a graphical app on the computer you already have, or to serve one to your own tools. [App overview](https://lmstudio.ai/docs/app), [System requirements](https://lmstudio.ai/docs/app/system-requirements)
- Pick Ragon if you want a coding agent that reads your repository, runs commands and edits code, with the model on your own DGX Spark, Mac or AMD Ryzen AI Max machine. [Terminal agent](https://ragon.dreamference.ai/docs/terminal/overview/), [Ragon overview](https://ragon.dreamference.ai/docs/)

## Try Ragon

[Check whether your machine can run it](../get-started/will-it-run.md), then [install it](../get-started/installation.md).
