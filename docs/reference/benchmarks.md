# Benchmarks

Each release's result on SWE-bench Verified, against the default of the release before it: the
tasks solved out of the tasks run, the p-value of the paired comparison where there is one, and the
wall time of the run. Only numbers tied to a release are published.

!!! note "How to read these numbers"
    Measured on a DGX Spark with the project's harness; it compares configurations, it is not a leaderboard score.

No release has a published result yet.

## Every number, with its history

The history of every published SWE-bench number, slice by slice: [SWE-bench history](swe-bench-history.md)

## Speed on a Mac

Ragon on an Apple silicon Mac against Splash, the fastest competing Mac server we measured, per chip. The same
table is on the [Mac node](../nodes/mac.md) page; the raw rows are in [`speed-mac.json`](https://github.com/dreamference/ragon/blob/main/docs/speed-mac.json).

<!-- mac-speed:begin -->

> **DRAFT.** Numbers below are placeholders from the planning rows, not the final re-measure. {{TBD final re-measure}}

#### M5 Pro

Splash 1.7.4, default mode, model unsloth/Qwen3.8-27B-GGUF UD-Q4_K_M. Ours: build DRAFT-fixture. Median of 3 repetitions. **DRAFT: not final numbers, regenerated from the last re-measure.**

| Row | Mode | Unit | Ragon | Splash (default) | Result |
| --- | --- | --- | --- | --- | --- |
| S3 Read a 2K-token prompt | greedy (temperature 0) | tok/s | DRAFT 460.6 | DRAFT 685.9 | DRAFT slower by 33 % |
| S4 First token after a 2K prompt | greedy (temperature 0) | s | DRAFT 4.477 | DRAFT 3 | DRAFT slower by 33 % |
| S6 Read a 100K-token prompt | greedy (temperature 0) | tok/s | DRAFT pending | DRAFT pending | DRAFT pending |
| S8 Write a short answer | greedy (temperature 0) | tok/s | DRAFT 63.9 | DRAFT 88.9 | DRAFT slower by 28 % |
| S8s Write a short answer, sampled (server default temperature) | sampled | tok/s | DRAFT SLOT: sampled row (gates row 45) | DRAFT pending | DRAFT pending |
| S13 Four short streams, total write | greedy (temperature 0) | tok/s | DRAFT pending | DRAFT 205.9 | DRAFT pending |
| S13t Four short streams, first token | greedy (temperature 0) | s | DRAFT pending | DRAFT 0.653 | DRAFT pending |

Where Ragon is slower than Splash today: S3, S4, S8.

#### M5 Max

Splash 1.7.4, default mode, model unsloth/Qwen3.8-27B-GGUF UD-Q4_K_M. Ours: build DRAFT-fixture. Median of 3 repetitions. **DRAFT: not final numbers, regenerated from the last re-measure.**

| Row | Mode | Unit | Ragon | Splash (default) | Result |
| --- | --- | --- | --- | --- | --- |
| S3 Read a 2K-token prompt | greedy (temperature 0) | tok/s | DRAFT 732 | DRAFT 1280 | DRAFT slower by 43 % |
| S4 First token after a 2K prompt | greedy (temperature 0) | s | DRAFT 2.82 | DRAFT 1.6 | DRAFT slower by 43 % |
| S6 Read a 100K-token prompt | greedy (temperature 0) | tok/s | DRAFT 680 | DRAFT 885 | DRAFT slower by 23 % |
| S8 Write a short answer | greedy (temperature 0) | tok/s | DRAFT 77.7 | DRAFT 153.5 | DRAFT slower by 49 % |
| S8s Write a short answer, sampled (server default temperature) | sampled | tok/s | DRAFT SLOT: sampled row (gates row 45) | DRAFT pending | DRAFT pending |
| S13 Four short streams, total write | greedy (temperature 0) | tok/s | DRAFT 60.5 | DRAFT 365 | DRAFT slower by 83 % |
| S13t Four short streams, first token | greedy (temperature 0) | s | DRAFT pending | DRAFT 0.46 | DRAFT pending |

Where Ragon is slower than Splash today: S3, S4, S6, S8, S13.

<!-- mac-speed:end -->
