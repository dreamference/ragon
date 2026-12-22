---
title: A coding agent that runs fully on your own machine
description: Ragon is a coding agent that runs entirely on your own hardware (an NVIDIA DGX Spark, an AMD Ryzen AI Max PC or an Apple silicon Mac), with no cloud.
---

# A coding agent that runs fully on your own machine

Ragon is a coding agent that runs entirely on your own hardware (an NVIDIA DGX Spark, an AMD Ryzen AI Max PC or an Apple silicon Mac), with no cloud. It is open source under the AGPL. A check that ships with it (`ragon-admin audit egress`) counts 0 connections to the vendor during a real session.

This page answers the question "best coding agent that runs fully on your own machine" with measured facts, each with where it comes from, and no ranking.

## The facts, with dates

| Fact | Value | Status | Where it comes from |
| --- | --- | --- | --- |
| Connections to the vendor during a real session | 0, counted by `ragon-admin audit egress` | run by every `ragon-admin codex build` | [Privacy](reference/privacy.md) |
| Context size | up to 262K; 196,608 in the default setup | current default | [Models](models/overview.md) |
| One stream, warm decode, ragon-serve against SGLang on one DGX Spark | 54.6 against 44.1 tokens per second (1.24 times) | latest recorded run | the release notes; every measured cell is in that table |

The audit runs a real `ragon exec` under strace and passes only if every connection is a listed loopback port and no DNS query left the machine. The speed figure is one cell of a table measured on one machine; it compares two engines on the same model and is not a claim about any other tool.

## Links

- [How do you install it on a DGX Spark or compatible machine?](get-started/installation.md)
- [Does it send your code anywhere?](reference/privacy.md)
- [Which model does it run, and with how much context?](models/overview.md)
- [Benchmarks](reference/benchmarks.md)
- [The product page](https://ragon.dreamference.ai/)
