# Mac node

Ragon 0.9.10 runs the model on an Apple silicon Mac (M5 Max and M5 Pro), like on a DGX Spark. The table
below is generated from our own dated measurements and shows how it compares with Splash, the fastest competing
Mac server we measured.
{{TBD DRAFT: remove this line when the table is regenerated from the final re-measure}}

## What works

- The model server (`ragon-serve`) runs on the Mac's GPU through Metal, with the drafter and its sparse head, and the
  Neural Engine helps with reading long prompts.
- The node uses the same services as a DGX Spark node: the terminal agent, the web page, accounts and the monitor.
- It needs **64 GB or more of unified memory**; the full tier is 128 GB.
- **Image input** on a Mac arrives in 0.9.11. In 0.9.10 a Mac node answers a request that contains an image with a clear refusal (HTTP 400, "images are not supported on the Metal backend"); text requests are unaffected.
- Other machines connect to a Mac node the same way as to any node: [Connect from another computer](connect.md).

## Where it is slower today

- Reading long prompts, writing with several streams at once, and short answers are slower than Splash today;
  the table says by how much, and the line under each table names the rows.
- The table's rows are greedy (temperature 0). Agent requests sample at the server's default temperature, where the
  tree-drafting speed-up does not run; the sampled row is a marked slot until it is measured on both chips.
- {{TBD opt-in fixed-sampling setting (gates row 49): name and one line, from that job}}

## Measured: Ragon against Splash

Same Mac, same prompts, 400 generated tokens, median of 3 repetitions, Splash in its default mode
(version and model under each table). Units: tokens per second (higher is better) or seconds (lower is better).
Every number is **greedy (temperature 0)** unless the row says sampled.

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

The raw rows are in [`speed-mac.json`](../speed-mac.json). To measure again on your own Mac, see
[Run the benchmarks yourself](../run-benchmarks.md).
