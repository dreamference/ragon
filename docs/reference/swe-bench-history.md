---
title: How have Ragon's SWE-bench results changed by release?
description: How have Ragon's SWE-bench results changed by release?
---

# How have Ragon's SWE-bench results changed by release?

See how Ragon performed across repeated runs of the same SWE-bench Verified task sets.

Compare **Resolved** within one table. Each table uses a different set of tasks. The last column counts tasks whose result changed since the preceding run, including both newly solved and newly missed tasks.

For release comparisons, see [Benchmarks](benchmarks.md).

## Slice 1 (39 tasks)

| Date | Run | Build / engine | Recipe | Resolved | Timeouts | Gross flips vs previous |
| --- | --- | --- | --- | --- | --- | --- |
| 2026-11-07 | 0.9.0 weekend | 0.9.0 / ragon-serve (SGLang then) | one engine session per agent, function-call exec tool, apply-patch off, 60-minute task limit | 30 of 39 | n/a | first |
| 2026-11-09 | 0.9.1 night (a) | 0.9.1 / ragon-serve | one engine session per agent, 60-minute task limit | 28 of 39 | n/a | 2 of 39 |
| 2026-11-10 | 0.9.1 night (b) | 0.9.1 / ragon-serve | one engine session per agent, 60-minute task limit | 24 of 39 | n/a | 4 of 39 |
| 2026-11-10 | 0.9.4 (1st) | 0.9.4 / ragon-serve, integration build 7d831bf | one engine session per agent, 60-minute task limit | 28 of 39 | 3 timeouts, 1 starved | 4 of 39 |
| 2026-11-10 | 0.9.4 (2nd) | 0.9.4 / ragon-serve, integration build 7d831bf | one engine session per agent, 60-minute task limit | 26 of 39 | 3 timeouts, 1 starved | 2 of 39 |
| 2026-11-11 | 0.9.4 (3rd) | 0.9.4 / ragon-serve, integration build 7d831bf | one engine session per agent, 60-minute task limit | 27 of 39 | 3 timeouts, 1 starved | 1 of 39 |
| 2026-11-11 | 0.9.4 (4th) | 0.9.4 / ragon-serve, integration build 7d831bf | one engine session per agent, 60-minute task limit | 30 of 39 | 3 timeouts, 1 starved | 3 of 39 |
| 2026-11-12 | 0.9.5 image | 0.9.6 / ragon-serve, engine image 47277016 (session-protect) | two session slots, 60-minute task limit | 28 of 39 | 0 timeouts, 0 starved | 2 of 39 |
| 2026-11-30 | 0.9.9 release full run | 0.9.9 / ragon-serve | two session slots (--sessions 2), sparse drafter head, 60-minute task limit | 28 of 39 | 0 timeouts, starved not checked | 0 of 39 |

Spread: its 9 runs resolve 24 to 30 of 39; 0 to 4 gross flipped tasks between its runs.

## Slice 2 (106 tasks)

| Date | Run | Build / engine | Recipe | Resolved | Timeouts | Gross flips vs previous |
| --- | --- | --- | --- | --- | --- | --- |
| 2026-11-07 | 0.9.0 weekend | 0.9.0 / ragon-serve (SGLang then) | one engine session per agent, function-call exec tool, apply-patch off, 60-minute task limit | 70 of 106 | n/a | first |
| 2026-11-09 | 0.9.1 night | 0.9.1 / ragon-serve | one engine session per agent, 60-minute task limit | 67 of 106 | n/a | 3 of 106 |
| 2026-11-11 | 0.9.4 | 0.9.4 / ragon-serve, integration build 7d831bf | one engine session per agent, 60-minute task limit | 69 of 106 | 4 timeouts, starved not checked | 2 of 106 |
| 2026-11-30 | 0.9.9 release full run | 0.9.9 / ragon-serve | two session slots (--sessions 2), sparse drafter head, 60-minute task limit | 71 of 106 | 2 timeouts, starved not checked | 2 of 106 |

Spread: its 4 runs resolve 67 to 71 of 106; 2 to 3 gross flipped tasks between its runs.

## Slice 3 (106 tasks)

| Date | Run | Build / engine | Recipe | Resolved | Timeouts | Gross flips vs previous |
| --- | --- | --- | --- | --- | --- | --- |
| 2026-11-07 | 0.9.0 weekend | 0.9.0 / ragon-serve (SGLang then) | one engine session per agent, function-call exec tool, apply-patch off, 60-minute task limit | 76 of 106 | n/a | first |
| 2026-11-09 | 0.9.1 night | 0.9.1 / ragon-serve | one engine session per agent, 60-minute task limit | 73 of 106 | n/a | 3 of 106 |
| 2026-11-11 | 0.9.4 | 0.9.4 / ragon-serve, integration build 7d831bf | one engine session per agent, 60-minute task limit | 69 of 106 | 4 timeouts, 1 starved | 4 of 106 |
| 2026-11-12 | 0.9.5 image | 0.9.6 / ragon-serve, engine image 47277016 (session-protect) | two session slots, 60-minute task limit | 69 of 106 | 0 timeouts, 0 starved | 0 of 106 |
| 2026-11-30 | 0.9.9 release full run | 0.9.9 / ragon-serve | two session slots (--sessions 2), sparse drafter head, 60-minute task limit | 67 of 106 | 2 timeouts, starved not checked | 2 of 106 |

Spread: its 5 runs resolve 67 to 76 of 106; 0 to 4 gross flipped tasks between its runs.

## Slice 4 (106 tasks)

| Date | Run | Build / engine | Recipe | Resolved | Timeouts | Gross flips vs previous |
| --- | --- | --- | --- | --- | --- | --- |
| 2026-11-07 | 0.9.0 weekend | 0.9.0 / ragon-serve (SGLang then) | one engine session per agent, function-call exec tool, apply-patch off, 60-minute task limit | 72 of 106 | n/a | first |
| 2026-11-09 | 0.9.1 night | 0.9.1 / ragon-serve | one engine session per agent, 60-minute task limit | 69 of 106 | n/a | 3 of 106 |
| 2026-11-11 | 0.9.4 | 0.9.4 / ragon-serve, integration build 7d831bf | one engine session per agent, 60-minute task limit | 75 of 106 | n/a | 6 of 106 |
| 2026-11-12 | 0.9.5 image | 0.9.6 / ragon-serve, engine image 47277016 (session-protect) | two session slots, 60-minute task limit | 69 of 106 | 0 timeouts, 0 starved | 6 of 106 |
| 2026-11-30 | 0.9.9 release full run | 0.9.9 / ragon-serve | two session slots (--sessions 2), sparse drafter head, 60-minute task limit | 72 of 106 | 3 timeouts, starved not checked | 3 of 106 |

Spread: its 5 runs resolve 69 to 75 of 106; 3 to 6 gross flipped tasks between its runs.

## Method

Each row is one run of a task subset from SWE-bench Verified on a DGX Spark. The harness grades each task in its own container. A timeout is a task that reached its time limit. A starved timeout is one that never received its first reply, and is counted apart. See [Run the benchmarks yourself](../run-benchmarks.md) for reproduction steps.
