# AMD Ryzen AI Max+ 395, 128 GB, Linux

Measured on 2026-12-04 with a Radeon 8060S, Ubuntu 24.04 and 64 GiB of RAM reserved for the GPU. HIP ragon-serve was built from `30fc47ea3c63` on `eng/hip-linux-0910`. It served Qwen3.8-27B NVFP4 with the DFlash2 ScaleSearch drafter and sparse head. Each repetition verified the sparse-head load.

## Measured rows used by the release table

A client streamed greedy completions from a single server. Source-code prompts had unique prefixes. Rates and latencies are medians of three repetitions, with the median taken within each repetition first. Memory is the mean of the three repetitions and includes both the drop in Linux available memory and the increase in reserved VRAM use. Cold starts dropped the page cache. Warm starts immediately followed a warm-up start.

| Row | Value |
|---|---:|
| Read, 2K / 32K / 100K prompt | 528 / 460 / 346 tok/s |
| Write, 400 tokens | 38.1 tok/s |
| First token, 2K / 30K / 100K prompt | 3.93 / 66.3 / 289 s |
| Second turn, 30K / 100K conversation | 0.211 / 0.469 s |
| Two streams, aggregate write / median first token | 39.6 tok/s / 5.70 s |
| Four streams, aggregate write / median first token | 42.0 tok/s / 9.70 s |
| Load, warm / cold | 1.93 / 11.4 s |
| Memory at 32,768 context, idle / after 32K | 26.6 / 28.0 GiB |
| Memory at 131,072 context, idle / after 100K | 32.9 / 34.4 GiB |

Each concurrent stream sent a roughly 2K-token prompt and requested 400 tokens. The 131,072-token memory measurements used a single session. With the production page-pool settings, the separate startup check logged three sessions, a 160,064-token context and a 10,012 MiB pool. The release table marks the session count as a plan estimate.

## 64 GB entry tier

The 64 GB Linux machine has no measured speed or session count. At a 36 or 40 GiB GPU reservation, the production planner for this build returns zero sessions after reserving memory for weights, workspace and cache. The entry row leaves those cells empty.

## Comparison with a general local runner

Three repetitions used release b12858 of the general runner, the same prompt corpus and a Q4_K_M target from revision `c1869413`. Both plain GPU backends and the faster Vulkan speculative configuration were measured. The speculative probe timed six draft configurations on a 400-token greedy completion. It selected DFlash with a requested depth of eight (seven after the runner's block-size limit).

| Row | Ragon | Vulkan | ROCm | Vulkan with draft |
|---|---:|---:|---:|---:|
| Read 2K / 32K / 100K (tok/s) | 528 / 460 / 346 | 323 / 285 / 217 | 385 / 329 / 243 | 332 / 280 / 214 |
| Write 400 (tok/s) | 38.1 | 11.0 | 11.1 | 27.4 |
| First token 2K / 30K / 100K (s) | 3.93 / 66.3 / 289 | 6.45 / 107 / 460 | 5.41 / 92.9 / 412 | 6.26 / 109 / 467 |
| Second turn 30K / 100K (s) | 0.211 / 0.469 | 0.478 / 0.692 | 0.433 / 0.605 | 0.544 / 0.821 |
| Two streams, aggregate tok/s / median first token (s) | 39.6 / 5.70 | 15.4 / 13.0 | 16.0 / 11.2 | 22.9 / 13.0 |
| Four streams, aggregate tok/s / median first token (s) | 42.0 / 9.70 | 22.8 / 25.5 | 22.8 / 22.4 | 30.3 / 26.1 |
| Warm / cold load (s) | 1.93 / 11.4 | 1.99 / 11.3 | 1.90 / 11.7 | 2.30 / 12.7 |
| 32K memory, idle / after 32K (GiB) | 26.6 / 28.0 | 20.9 / 28.9 | 21.1 / 22.1 | 23.9 / 25.5 |
| Maximum-context memory, idle / after 100K (GiB) | 32.9 / 34.4 | 35.3 / 44.1 | 35.6 / 39.1 | 38.3 / 43.6 |

All 13 speed and latency measurements favored Ragon. Warm load finished within 5% of the fastest general runner. At 32K the idle memory bar was 24.40 GiB, which Ragon exceeded by 2.22 GiB. At matched 131,072 context the additional Vulkan run measured 27.11 GiB idle and 35.81 GiB after 100K. Ragon exceeded the matched idle bar by 1.96 GiB and met the after-100K bar. The memory limits allow 5% above plain Vulkan plus the 2.33 GiB weight difference.

Four of five greedy responses matched exactly across the four columns. All four reached the 64-token cap on the prime-function prompt. With a 256-token limit all four completed the function and produced identical Python syntax trees. Only whitespace around exponentiation differed.
