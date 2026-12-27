---
title: "Ragon and llama.cpp: what is the difference?"
description: Compare Ragon and llama.cpp for local coding, model choice, and cloud access.
---

# Ragon and llama.cpp: what is the difference?

This page shows whether you need a coding agent on a node of your own (Ragon) or an inference engine to build on (llama.cpp).

A turnkey local AI engine. Fully compatible with Claude and Codex. Match Anthropic and OpenAI on hardware you own. Runs entirely on your DGX Spark, Apple silicon Mac or AMD Ryzen AI Max PC. It is open source under the AGPL. API support varies by endpoint and field. See the [compatibility table](../reference/claude-api.md) for supported requests and known gaps. llama.cpp is an open-source engine, under the MIT license, that runs language and multimodal models. [Ragon overview](https://ragon.dreamference.ai/docs/), [llama.cpp overview](https://github.com/ggml-org/llama.cpp).

This page is written by the Ragon project, which builds Ragon.

Sources checked on 2026-12-22. Next review due 2027-03-22.

| Topic | Ragon | llama.cpp |
| --- | --- | --- |
| Coding workflow | Ragon's terminal agent reads repository files, runs commands, and edits code. [Terminal agent](https://ragon.dreamference.ai/docs/terminal/overview/) | llama.cpp is the engine; its server supports tool calling and has experimental built-in tools and an agent mode, with security warnings. [Server documentation](https://github.com/ggml-org/llama.cpp/tree/master/tools/server) |
| Model choice | Ragon sets up and serves its default coding model on your node. [Models](https://ragon.dreamference.ai/docs/models/overview/) | You choose a model in the GGUF format and its quantization. [README](https://github.com/ggml-org/llama.cpp) |
| Cloud access | Ragon sends model prompts to your own node and offers an air-gapped mode that takes the network away from the agent's sandboxed commands. [Terminal agent](https://ragon.dreamference.ai/docs/terminal/overview/), [Privacy & security](https://ragon.dreamference.ai/docs/reference/privacy/) | It runs on your own machine or in a cloud you set up; its server has an `--offline` option that blocks network access. [README](https://github.com/ggml-org/llama.cpp), [Server documentation](https://github.com/ggml-org/llama.cpp/tree/master/tools/server) |

## What llama.cpp does well

- It runs on many kinds of hardware, including CPUs and GPUs from several vendors. [Build documentation](https://github.com/ggml-org/llama.cpp/blob/master/docs/build.md)
- Its server offers OpenAI-compatible and Anthropic-compatible endpoints. [Server documentation](https://github.com/ggml-org/llama.cpp/tree/master/tools/server)
- It is open source under the MIT license. [README](https://github.com/ggml-org/llama.cpp)
- It runs quantized models, which need less memory. [Server documentation](https://github.com/ggml-org/llama.cpp/tree/master/tools/server)

## Which should you pick

- Pick llama.cpp if you want to choose the model, the quantization and the hardware yourself and build your own tools on the engine. [README](https://github.com/ggml-org/llama.cpp), [Server documentation](https://github.com/ggml-org/llama.cpp/tree/master/tools/server)
- Pick Ragon if you want a coding agent that reads your repository, runs commands and edits code, with the model on your own DGX Spark, Mac or AMD Ryzen AI Max machine. [Terminal agent](https://ragon.dreamference.ai/docs/terminal/overview/), [Ragon overview](https://ragon.dreamference.ai/docs/)

## Try Ragon

[Check whether your machine can run it](../get-started/will-it-run.md), then [install it](../get-started/installation.md).
