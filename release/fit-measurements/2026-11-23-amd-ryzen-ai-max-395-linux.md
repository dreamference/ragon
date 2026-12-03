# AMD Ryzen AI Max+ 395, 128 GB, Linux: measured 2026-11

Chip: AMD Ryzen AI Max+ 395, gfx1151, 128 GB unified memory, Linux, on the AMD Linux test box. These figures were collected for the 1.0 speed-bar plan of 2026-11-23 from the earlier engine reports on the same box; the plan quotes them and does not record an engine commit.

- Engine: the HIP ragon-serve engine (commit not recorded in the plan report).
- Method: cold prefill of a 32K prompt, and the agent-long decode run (BF16 weights, 123.2 ms a step on Linux against 122.5 ms on Windows).
- Date: 2026-11-23.

## Measured rows used by the release table

| Row | Value |
|---|---|
| read (cold prefill), 32K prompt | 333-337 tok/s (3.4 to 3.8 % above Windows on the engine of that date) |
| write, agent-long run | within 1 % of the Windows figure of the same engine (ms a step, 123.2 against 122.5); no absolute figure on the current engine |
| model load, page cache warm | about 3 s |

The release table therefore carries only the reading figure as measured; writing stays "not measured yet" as a number, because the one reading is a ratio to another row.
