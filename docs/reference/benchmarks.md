# Benchmarks

Each release's result on SWE-bench Verified, against the default of the release before it: the
tasks solved out of the tasks run, the p-value of the paired comparison where there is one, and the
wall time of the run. Only numbers tied to a release are published.

!!! note "How to read these numbers"
    SWE-bench Verified runs are measured on a DGX Spark with the project's harness; they compare configurations on the same hardware rather than claiming a public leaderboard score.

## SWE-bench Verified

No tagged release through 0.9.9.2 has a published paired SWE-bench Verified table yet. For **0.9.10** (<strong class="new-0910">New in 0.9.10</strong> — 0.9.10 is coming on 20 December 2026), the paired release-candidate comparison is **in final testing**.

The history of every published SWE-bench number, slice by slice: [SWE-bench history](swe-bench-history.md).

## 0.9.10 platform and engine measurements

<p><strong class="new-0910">New in 0.9.10</strong> 0.9.10 is coming on 20 December 2026. The figures below are measured 6 December 2026; final figures come with the release.</p>

### DGX Spark, Windows on AMD and Linux on AMD

| Platform and engine | Workload / metric | Measured (6 December 2026) | Gate status |
| --- | --- | --- | --- |
| **NVIDIA DGX Spark** (`ragon-serve`, CUDA) | True-fork `10K x 8` first token | **0.630 s** on signed engine line (`0.483 s` batch-gap candidate vs `0.606 s` on SGLang) | Signed (`ae1dc10`); release-head soak in final testing |
| **Linux on AMD Ryzen AI Max+ 395** (`ragon-serve-hip`, Ubuntu 24.04) | Warm model load / idle at 32K / single-stream coding decode | **1.95 s** load · **24.1 GiB** idle · **45.8 tok/s** decode | Speed & pressure passed; full-stage live gate in final testing |
| **Windows 11 on AMD Ryzen AI Max+ 395** (`ragon-serve.exe`, native HIP) | Model load / idle at 32K / resident after 32K & 100K | **6.00 s** load · **24.74 GiB** idle after trim (`22.14 GiB` plain) · **27.76 GiB** after 32K & **42.84 GiB** after 100K (pre-trim W2 build; `26.48 GiB` single-rep after 32K with trim) | Idle memory & pressure passed; folded-head W2 & composed soak in final testing |

### Apple silicon Mac: Ragon against Splash

Same Mac, same prompts, 400 generated tokens, median of 3 repetitions, Splash in its default mode. Units: tokens per second (`tok/s`, higher is better) or seconds (`s`, lower is better). See [Apple silicon Mac](../nodes/mac.md) for hardware tiers and settings, and [`speed-mac.json`](../speed-mac.json) for the raw series.

<!-- mac-speed:begin -->

<style>.mac-speed-wrap table:not([class]) :is(th,td){overflow-wrap:normal;word-break:normal}.mac-speed-wrap table:not([class]) :is(th,td):nth-child(n+2){white-space:nowrap}</style>

> Measured 6 December 2026; final figures come with the release. Cells marked **in final testing** are running on the release gate.

#### M5 Pro (Apple M5 Pro, 64 GB unified memory)

Splash 1.7.4, default mode, model `unsloth/Qwen3.8-27B-GGUF UD-Q4_K_M`. Ragon 0.9.10 (Metal, Q4 projections and Neural Engine on by default), greedy (temperature 0) unless marked `sampled`, median of 3 repetitions; measured 6 December 2026; final figures come with the release.

<div class="mac-speed-wrap" style="overflow-x:auto" markdown="1">

| Row | Ragon | Splash (default) | Result |
| --- | --- | --- | --- |
| S3 Read a 2K-token prompt (tok/s) | 460.6 | 685.9 | slower by 33 % |
| S4 First token after a 2K prompt (s) | 4.477 | 3 | slower by 33 % |
| S6 Read a 100K-token prompt (tok/s) | in final testing | in final testing | in final testing |
| S8 Write a short answer (tok/s) | 63.9 | 88.9 | slower by 28 % |
| S8s Write a short answer, sampled (server default temperature) (tok/s, sampled) | in final testing | in final testing | in final testing |
| S13 Four short streams, total write (tok/s) | in final testing | 205.9 | in final testing |
| S13t Four short streams, first token (s) | 0.691 | 0.662 | level (-4 %) |

</div>

Where Ragon is slower than Splash today: S3, S4, S8.

#### M5 Max (Apple M5 Max, 128 GB unified memory)

Splash 1.7.4, default mode, model `unsloth/Qwen3.8-27B-GGUF UD-Q4_K_M`. Ragon 0.9.10 (Metal, Q4 projections and Neural Engine on by default), greedy (temperature 0) unless marked `sampled`, median of 3 repetitions; measured 6 December 2026; final figures come with the release.

<div class="mac-speed-wrap" style="overflow-x:auto" markdown="1">

| Row | Ragon | Splash (default) | Result |
| --- | --- | --- | --- |
| S3 Read a 2K-token prompt (tok/s) | 803.2 | 1280 | slower by 37 % |
| S4 First token after a 2K prompt (s) | 2.568 | 1.6 | slower by 38 % |
| S6 Read a 100K-token prompt (tok/s) | 676.8 | 885 | slower by 24 % |
| S8 Write a short answer (tok/s) | 103.1 | 153.5 | slower by 33 % |
| S8s Write a short answer, sampled (server default temperature) (tok/s, sampled) | in final testing | in final testing | in final testing |
| S13 Four short streams, total write (tok/s) | 60.5 | 365 | slower by 83 % |
| S13t Four short streams, first token (s) | in final testing | 0.46 | in final testing |

</div>

Where Ragon is slower than Splash today: S3, S4, S6, S8, S13.

<!-- mac-speed:end -->
