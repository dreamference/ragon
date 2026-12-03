# AMD Ryzen AI Max+ 395, 128 GB, Windows 11: measured 2026-11-30

Chip: AMD Ryzen AI Max+ 395 with Radeon 8060S, 128 GB unified memory, Windows 11, on the Windows test box. The machine was idle at the start; one engine was on the GPU at a time.

- Engine: HIP ragon-serve, commit 91b5573 (branch eng/hip-serve-min), in its normal production configuration: Qwen3.8-27B NVFP4 (21.9 GB), the dflash2-scalesearch drafter and the sparse drafter head. The write column below therefore already includes the engine's own speculative decoding.
- Method: client-side streaming of the completions endpoint, greedy, raw chat template, unique prefix on every prompt, source text as the corpus, median of 3 repetitions. Every engine held the model's full 262,144-token context. Memory is the drop in available memory since right before the server started.
- Date: 2026-11-30.

## Measured rows used by the release table

| Row | Value |
|---|---|
| read (prefill), 2K prompt | 540 tok/s |
| read (prefill), 32K prompt | 508 tok/s |
| read (prefill), 100K prompt | 365 tok/s |
| write, 400 tokens | 38 tok/s |
| first token, 2K prompt | 3.84 s |
| first token, 30K prompt | 60 s |
| first token, 100K prompt | 274 s |
| second turn, 30K conversation | 1.16 s |
| second turn, 100K conversation | 9.43 s |
| four streams, total write (8K each) | 34 tok/s |
| four streams, first token median | 18 s |
| model load | 42 s |
| memory, idle, 32K context server | 35 GB |

## Comparison with a general local runner

The best configuration of a general local runner (the faster of its two GPU builds per row) was measured on the same machine with a 4-bit weight file of about the same bits per weight. Reading was 1.60 to 1.70 times and writing 1.62 times as fast on this engine; four-stream total 1.57 times. The comparison is not all wins: this engine loses on model load (42 s against 7 s), on memory (7 to 15 GB more), and on the second turn of a long conversation (1.16 s against 0.46 to 0.64 s at 30K; 9.43 s against 0.66 to 1.03 s at 100K). A comparison line in the product therefore covers reading and writing only. Measured 2026-11-30.

The server's plan for a 64 GB machine of this chip holds 2 conversations at 131,072 tokens each, at the same speed per conversation as the 128 GB machine (same chip). The release table marks the count and the speed of the 64 GB row as estimates (rules `server_plan` and `same_chip_less_memory`), based on this file.
