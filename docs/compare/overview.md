---
title: How does Ragon compare?
description: Short, sourced comparisons of Ragon with Claude Code, Codex, Ollama, LM Studio and llama.cpp.
---

# How does Ragon compare?

These pages help you decide whether Ragon or another tool fits you, with a source beside each claim.

A turnkey local AI engine. Fully compatible with Claude and Codex. Match Anthropic and OpenAI on hardware you own. Runs entirely on your DGX Spark, Apple silicon Mac or AMD Ryzen AI Max PC. It is open source under the AGPL. API support varies by endpoint and field. See the [compatibility table](../reference/claude-api.md) for supported requests and known gaps.

The short answer:

- Choose **Ragon** if your code and prompts should be processed on hardware you own.
- Choose a **cloud coding agent** if you want the vendor's largest models and no hardware to run.
- Choose a **model runtime** if you want to pick the model yourself and connect your own tools to it.

## What to compare

- **Where the model runs.** Ragon serves its model on your node. Claude Code uses Anthropic's service or a cloud provider. Codex uses OpenAI's service unless you set up a local provider. Ollama, LM Studio and llama.cpp run models on your own machine.
- **What you get.** Ragon installs the model server together with a terminal agent, a desktop app and a browser page. A runtime gives you the server; you add the coding agent.
- **Which model.** Ragon is tuned for its default open model, and you can [change it](../models/changing-models.md). Do not expect that model to match the largest cloud models on the hardest tasks. The [Benchmarks](../reference/benchmarks.md) page has the measured results.
- **What leaves your network.** With Ragon, prompts and code are processed on your node. Web search and similar features send requests out, unless you turn on the [air gap](../nodes/air-gap.md).

## Comparisons

- [Ragon and Claude Code](claude-code.md): a cloud coding agent
- [Ragon and Codex](codex.md): the coding agent Ragon's terminal is built from
- [Ragon and Ollama](ollama.md): a model runtime with local and cloud models
- [Ragon and LM Studio](lm-studio.md): a desktop app for trying and serving models
- [Ragon and llama.cpp](llama-cpp.md): an engine to build your own tools on

Each page gives the date its sources were checked. The Ragon project writes them, so follow the links before you decide.

## Try Ragon

[Check whether your machine can run it](../get-started/will-it-run.md), then [install it](../get-started/installation.md).
