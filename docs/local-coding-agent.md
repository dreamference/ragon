---
title: A coding agent that runs fully on your own machine
description: A turnkey local AI engine. Fully compatible with Claude and Codex. Match Anthropic and OpenAI on hardware you own. Runs entirely on your DGX Spark, Apple silicon Mac or AMD Ryzen AI Max PC.
---

# A coding agent that runs fully on your own machine

A turnkey local AI engine. Fully compatible with Claude and Codex. Match Anthropic and OpenAI on hardware you own. Runs entirely on your DGX Spark, Apple silicon Mac or AMD Ryzen AI Max PC. It is licensed under the AGPL. A check that ships with it (`ragon-admin audit egress`) counts 0 connections to the vendor during a real session.

This page answers the question "best coding agent that runs fully on your own machine" with measured facts, each with its date and release, and no ranking.

## The facts, with dates

| Fact | Value | Release, date | Where it comes from |
| --- | --- | --- | --- |
| Connections to the vendor during a real session | 0, counted by `ragon-admin audit egress` | run by every `ragon-admin codex build` | [Privacy](reference/privacy.md) |
| Context size | up to 262K; 196,608 in the default setup | 0.9.8.1, 2026-11-21 | [Models](models/overview.md) |
| One stream, warm decode, ragon-serve against SGLang on one DGX Spark | 54.6 against 44.1 tokens per second (1.24 times) | 0.9.7, 2026-11-17 | the 0.9.7 release notes; every measured cell is in that table |

The audit runs a real `ragon exec` under strace and passes only if every connection is a listed loopback port and no DNS query left the machine. The speed figure is one cell of a table measured on one machine; it compares two engines on the same model and is not a claim about any other tool.

## Links

- [How do you install it on a DGX Spark or compatible machine?](get-started/installation.md)
- [Does it send your code anywhere?](reference/privacy.md)
- [Which model does it run, and with how much context?](models/overview.md)
- [Benchmarks](reference/benchmarks.md)
- [The product page](https://ragon.dreamference.ai/)
