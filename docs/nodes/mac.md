# Mac node

Ragon 0.9.10 runs the model on an Apple silicon Mac (M5 Max and M5 Pro), like on a DGX Spark. The table
below is generated from our own dated measurements and shows how it compares with Splash, the fastest competing
Mac server we measured.
Measured 2026-12-10 on build dfa377f5 (rows marked † on f797cfb5), Splash 1.7.4.

## What works

- The model server (`ragon-serve`) runs on the Mac's GPU through Metal, with the drafter and its sparse head, and the
  Neural Engine helps with reading long prompts.
- The node uses the same services as a DGX Spark node: the terminal agent, the web page, accounts and the monitor.
- It needs **64 GB or more of unified memory**; the full tier is 128 GB.
- **Image input** on a Mac arrives in 0.9.11. In 0.9.10 a Mac node answers a request that contains an image with a clear refusal (HTTP 400, "images are not supported on the Metal backend"); text requests are unaffected.
- Other machines connect to a Mac node the same way as to any node: [Connect from another computer](connect.md).

## Where it is slower today

The tables below say it row by row; in short:

- **M5 Max:** Ragon loses to Splash on model load and first start (20.4 s against 8.9 s), reading a prompt (2K -20 %, 32K -7 %, 100K -8 %), the first token (2K -24 %, 32K -7 %, 100K -9 %), short writing (-18 %), writing after a 2K prompt (-50 %) and after a 100K prompt (-35 %), four short streams in total (-69 %), four 4K streams in total (-20 % against default, -26 % against matched), and every memory row (idle footprint 51 GB against 20 GB). It wins the second turn (32K +23 %, 100K +39 %) and the first token of four 4K streams (+25 %); writing after a 32K prompt is a win against Splash's default mode (+25 %) and level against matched, and the first token of four short streams is level.
- **M5 Pro (64 GB default):** Ragon loses to Splash on every reading, first-token and writing row except the second turn and the 32K replay (the table has each figure), on four short streams in total (-68 %), and on idle memory; the second turn, the 32K replay, the wired peak of a 100K second turn and the first token of four 4K streams are wins.
- The table's rows are greedy (temperature 0). Agent requests sample at the server's default temperature, where the tree-drafting speed-up does not run; the sampled row is a marked slot until it is measured on both chips.
- Structured output is off by default on the Mac in 0.9.10, and speed is the same with it on (row 25 verdict 3c, on = off within noise); the table was measured with it on.
- On the M5 Pro at 64 GB the default start runs two sessions and leaves the Neural Engine split off; the M5 Max runs four sessions with the split on.
- {{TBD opt-in fixed-sampling setting (gates row 49): name and one line, from that job}}

## Measured: Ragon against Splash

Same Mac, same prompts, 400 generated tokens, median of 3 repetitions, Splash in its default mode
(version and model under each table). Units: tokens per second (higher is better) or seconds (lower is better).
Every number is **greedy (temperature 0)** unless the row says sampled.

<!-- mac-speed:begin -->

#### M5 Max

Splash 1.7.4; default mode: unsloth/Qwen3.8-27B-GGUF UD-Q4_K_M, matched mode: our own checkpoint through Splash. Ours: build dfa377f5, Structured output is off by default on the Mac in 0.9.10; these numbers were measured with it on, and speed is the same with it on (row 25 verdict 3c: on = off within noise). Median of 3 repetitions (the Splash cells are copied from the same chip's Splash run).

| Row | Mode | Unit | Ragon | Splash (default) | Splash (matched) | Against default | Against matched |
| --- | --- | --- | --- | --- | --- | --- | --- |
| S1 Load | greedy (temperature 0) | s | 20.4 | 8.92 | 6.99 | LOSS (-129 %) | LOSS (-192 %) |
| S2 First start | greedy (temperature 0) | s | 20.4 | 8.91 | 6.99 | LOSS (-129 %) | LOSS (-192 %) |
| S3 Read a 2K-token prompt | greedy (temperature 0) | tok/s | 1027 | 1278 | 1287 | LOSS (-20 %) | LOSS (-20 %) |
| S4 First token after a 2K prompt | greedy (temperature 0) | s | 2 | 1.61 | 1.6 | LOSS (-24 %) | LOSS (-25 %) |
| S5 Read a 32K-token prompt | greedy (temperature 0) | tok/s | 1064 | 1144 | 1119 | LOSS (-7 %) | LEVEL (-5 %) |
| S5t First token after a 32K prompt | greedy (temperature 0) | s | 30.4 | 28.3 | 28.9 | LOSS (-7 %) | LOSS (-5 %) |
| S6 Read a 100K-token prompt | greedy (temperature 0) | tok/s | 813 | 884 | 814 | LOSS (-8 %) | LEVEL (-0 %) |
| S6t First token after a 100K prompt | greedy (temperature 0) | s | 123 | 113 | 123 | LOSS (-9 %) | LEVEL (+0 %) |
| S7 Write after a 2K prompt | greedy (temperature 0) | tok/s | 84.5 | 170 | 127 | LOSS (-50 %) | LOSS (-33 %) |
| S8 Write a short answer | greedy (temperature 0) | tok/s | 131 | 159 | 150 | LOSS (-18 %) | LOSS (-13 %) |
| S8s Write a short answer, sampled (server default temperature) | sampled | tok/s | SLOT: sampled row (gates row 45) | pending | pending | n/a | n/a |
| S9a Write after a 32K prompt | greedy (temperature 0) | tok/s | 128 | 102 | 126 | WIN (+25 %) | LEVEL (+2 %) |
| S9b Write after a 100K prompt | greedy (temperature 0) | tok/s | 143 | 219 | 166 | LOSS (-35 %) | LOSS (-14 %) |
| S10 32K replay, first token | greedy (temperature 0) | s | 0.077 | 0.073 | 0.08 | LOSS (-5 %) | LEVEL (+4 %) |
| S11a Second turn 32K, first token | greedy (temperature 0) | s | 0.122 | 0.159 | 0.618 | WIN (+23 %) | WIN (+80 %) |
| S11b Second turn 100K, first token | greedy (temperature 0) | s | 0.12 | 0.197 | 0.242 | WIN (+39 %) | WIN (+50 %) |
| S12 Four 4K streams, total write | greedy (temperature 0) | tok/s | 59.4 | 74.1 | 80.3 | LOSS (-20 %) | LOSS (-26 %) |
| S13 Four short streams, total write | greedy (temperature 0) | tok/s | 116 | 374 | 348 | LOSS (-69 %) | LOSS (-67 %) |
| S13t Four short streams, first token | greedy (temperature 0) | s | 0.407 | 0.419 | 0.413 | LEVEL (+3 %) | LEVEL (+1 %) |
| S14 Four 4K streams, first token | greedy (temperature 0) | s | 9.02 | 12 | 12.7 | WIN (+25 %) | WIN (+29 %) |
| S15a Wired idle | greedy (temperature 0) | GiB | 57.4 | 21.4 | 24.5 | LOSS (-168 %) | LOSS (-134 %) |
| S15b Footprint after 100K | greedy (temperature 0) | GB | 53 | 33.3 | 51.4 | LOSS (-59 %) | LEVEL (-3 %) |
| S15c Wired peak, 100K second turn | greedy (temperature 0) | GiB | 64.4 | 53.3 | 90.5 | LOSS (-21 %) | WIN (+29 %) |
| S16 Footprint idle | greedy (temperature 0) | GB | 51 | 20.4 | 23.5 | LOSS (-150 %) | LOSS (-117 %) |
| S17 Footprint after 32K | greedy (temperature 0) | GB | 52 | 24.3 | 31.4 | LOSS (-114 %) | LOSS (-66 %) |
| S18 Wired peak at 32K | greedy (temperature 0) | GiB | 59 | 25.5 | 33.5 | LOSS (-131 %) | LOSS (-76 %) |
| S19 Wired peak at 100K | greedy (temperature 0) | GiB | 62.4 | 35.3 | 53.2 | LOSS (-77 %) | LOSS (-17 %) |

**Losses against Splash default:** S1 Load (-129 %); S2 First start (-129 %); S3 Read a 2K-token prompt (-20 %); S4 First token after a 2K prompt (-24 %); S5 Read a 32K-token prompt (-7 %); S5t First token after a 32K prompt (-7 %); S6 Read a 100K-token prompt (-8 %); S6t First token after a 100K prompt (-9 %); S7 Write after a 2K prompt (-50 %); S8 Write a short answer (-18 %); S9b Write after a 100K prompt (-35 %); S10 32K replay, first token (-5 %); S12 Four 4K streams, total write (-20 %); S13 Four short streams, total write (-69 %); S15a Wired idle (-168 %); S15b Footprint after 100K (-59 %); S15c Wired peak, 100K second turn (-21 %); S16 Footprint idle (-150 %); S17 Footprint after 32K (-114 %); S18 Wired peak at 32K (-131 %); S19 Wired peak at 100K (-77 %).

**Losses against Splash matched:** S1 Load (-192 %); S2 First start (-192 %); S3 Read a 2K-token prompt (-20 %); S4 First token after a 2K prompt (-25 %); S5t First token after a 32K prompt (-5 %); S7 Write after a 2K prompt (-33 %); S8 Write a short answer (-13 %); S9b Write after a 100K prompt (-14 %); S12 Four 4K streams, total write (-26 %); S13 Four short streams, total write (-67 %); S15a Wired idle (-134 %); S16 Footprint idle (-117 %); S17 Footprint after 32K (-66 %); S18 Wired peak at 32K (-76 %); S19 Wired peak at 100K (-17 %).

Against llama.cpp (commit 171527522610996f, M5 Max): Ragon is faster on every speed row (reading +48 %, +70 % and +83 % at 2K, 32K and 100K, plain writing +15 %, writing with the drafter +66 %, second turn); one loss: model load, 20.6 s against 2.10 s (-90 %).

#### M5 Pro

Splash 1.7.4; default mode: unsloth/Qwen3.8-27B-GGUF UD-Q4_K_M, matched mode: our own checkpoint through Splash. Ours: build dfa377f5, Structured output is off by default on the Mac in 0.9.10; these numbers were measured with it on, and speed is the same with it on (row 25 verdict 3c: on = off within noise). Median of 3 repetitions (the Splash cells are copied from the same chip's Splash run).

| Row | Mode | Unit | Ragon | Splash (default) | Splash (matched) | Against default | Against matched |
| --- | --- | --- | --- | --- | --- | --- | --- |
| S1 Load | greedy (temperature 0) | s | not measured | 11 | 11.6 | n/a | n/a |
| S2 First start | greedy (temperature 0) | s | not measured | 13 | 13.5 | n/a | n/a |
| S3 Read a 2K-token prompt | greedy (temperature 0) | tok/s | 489.2 | 775 | 655 | LOSS (-37 %) | LOSS (-25 %) |
| S4 First token after a 2K prompt | greedy (temperature 0) | s | 4.209 | 2.66 | 3.15 | LOSS (-58 %) | LOSS (-34 %) |
| S5 Read a 32K-token prompt | greedy (temperature 0) | tok/s | 451.7 | 651 | 610 | LOSS (-31 %) | LOSS (-26 %) |
| S5t First token after a 32K prompt | greedy (temperature 0) | s | 71.65 | 49.7 | 53.1 | LOSS (-44 %) | LOSS (-35 %) |
| S6 Read a 100K-token prompt | greedy (temperature 0) | tok/s | 340 | 489 | 436 | LOSS (-30 %) | LOSS (-22 %) |
| S6t First token after a 100K prompt | greedy (temperature 0) | s | 294.1 | 205 | 229 | LOSS (-43 %) | LOSS (-28 %) |
| S7 Write after a 2K prompt | greedy (temperature 0) | tok/s | 43.08 | 58.3 | 70.5 | LOSS (-26 %) | LOSS (-39 %) |
| S8 Write a short answer | greedy (temperature 0) | tok/s | 71.15 | 89.1 | 78.6 | LOSS (-20 %) | LOSS (-9 %) |
| S8s Write a short answer, sampled (server default temperature) | sampled | tok/s | SLOT: sampled row (gates row 45) | 89.2 | pending | n/a | n/a |
| S9a Write after a 32K prompt | greedy (temperature 0) | tok/s | 70.56 | 78.6 | 64.8 | LOSS (-10 %) | WIN (+9 %) |
| S9b Write after a 100K prompt | greedy (temperature 0) | tok/s | 74.55 | 119 | 90.7 | LOSS (-37 %) | LOSS (-18 %) |
| S10 32K replay, first token | greedy (temperature 0) | s | 0.003† | 0.113 | 0.125 | WIN (+97 %) | WIN (+98 %) |
| S11a Second turn 32K, first token | greedy (temperature 0) | s | 0.183† | 0.197 | 0.209 | WIN (+7 %) | WIN (+12 %) |
| S11b Second turn 100K, first token | greedy (temperature 0) | s | 0.231† | 0.299 | 0.324 | WIN (+23 %) | WIN (+29 %) |
| S12 Four 4K streams, total write | greedy (temperature 0) | tok/s | 31.39† | 40.6 | 39.2 | LOSS (-23 %) | LOSS (-20 %) |
| S13 Four short streams, total write | greedy (temperature 0) | tok/s | 63.72† | 198 | 176 | LOSS (-68 %) | LOSS (-64 %) |
| S13t Four short streams, first token | greedy (temperature 0) | s | 0.78† | 0.791 | 0.694 | LEVEL (+1 %) | LOSS (-12 %) |
| S14 Four 4K streams, first token | greedy (temperature 0) | s | 17.6† | 20.2 | 21.6 | WIN (+13 %) | WIN (+19 %) |
| S15a Wired idle | greedy (temperature 0) | GiB | 40.22 | 21.1 | 24.2 | LOSS (-91 %) | LOSS (-66 %) |
| S15b Footprint after 100K | greedy (temperature 0) | GB | not measured | 33.4 | 50.4 | n/a | n/a |
| S15c Wired peak, 100K second turn | greedy (temperature 0) | GiB | 38.26† | 52.2 | 52.3 | WIN (+27 %) | WIN (+27 %) |
| S16 Footprint idle | greedy (temperature 0) | GB | 35 | 20.4 | 23.6 | LOSS (-72 %) | LOSS (-48 %) |
| S17 Footprint after 32K | greedy (temperature 0) | GB | not measured | 24.4 | 31.4 | n/a | n/a |
| S18 Wired peak at 32K | greedy (temperature 0) | GiB | 41.05 | 25.1 | 33.1 | LOSS (-64 %) | LOSS (-24 %) |
| S19 Wired peak at 100K | greedy (temperature 0) | GiB | 41.05 | 35 | 52.2 | LOSS (-17 %) | WIN (+21 %) |

† Rows measured on build f797cfb5 (the spot run on the build above did not repeat them).

**Losses against Splash default:** S3 Read a 2K-token prompt (-37 %); S4 First token after a 2K prompt (-58 %); S5 Read a 32K-token prompt (-31 %); S5t First token after a 32K prompt (-44 %); S6 Read a 100K-token prompt (-30 %); S6t First token after a 100K prompt (-43 %); S7 Write after a 2K prompt (-26 %); S8 Write a short answer (-20 %); S9a Write after a 32K prompt (-10 %); S9b Write after a 100K prompt (-37 %); S12 Four 4K streams, total write (-23 %); S13 Four short streams, total write (-68 %); S15a Wired idle (-91 %); S16 Footprint idle (-72 %); S18 Wired peak at 32K (-64 %); S19 Wired peak at 100K (-17 %).

**Losses against Splash matched:** S3 Read a 2K-token prompt (-25 %); S4 First token after a 2K prompt (-34 %); S5 Read a 32K-token prompt (-26 %); S5t First token after a 32K prompt (-35 %); S6 Read a 100K-token prompt (-22 %); S6t First token after a 100K prompt (-28 %); S7 Write after a 2K prompt (-39 %); S8 Write a short answer (-9 %); S9b Write after a 100K prompt (-18 %); S12 Four 4K streams, total write (-20 %); S13 Four short streams, total write (-64 %); S13t Four short streams, first token (-12 %); S15a Wired idle (-66 %); S16 Footprint idle (-48 %); S18 Wired peak at 32K (-24 %).

<!-- mac-speed:end -->

The raw rows are in [`speed-mac.json`](../speed-mac.json). To measure again on your own Mac, see
[Run the benchmarks yourself](../run-benchmarks.md).
