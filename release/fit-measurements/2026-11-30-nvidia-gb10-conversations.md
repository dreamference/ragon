# NVIDIA GB10, 128 GB: ten conversations at once, measured 2026-11-30

Chip: NVIDIA GB10, 128 GB unified memory, Linux, on a GB10 test node (the node's production server was stopped for the window and restored afterwards).

- Engine: ragon-serve with paged KV, the 32 GiB pool (`--kv-pool-mb 32768`), ten conversation streams.
- Method: four arms of 1200 s, in an ABBA order, with the same histories on both servers. Two mixes: a heavy mix (histories up to 180K tokens) and an ordinary mix (the ten-conversation mix of the release table). The paged server was compared with the older server of four fixed slots.
- Date: 2026-11-30.

## Measured rows used by the release table

| Row | Paged, ten conversations | Four fixed slots |
|---|---|---|
| ordinary mix, total output | 45.6 tok/s | 19.8 tok/s |
| ordinary mix, later-turn first token, 2K history | 21.0 s | 120 s |
| ordinary mix, later-turn first token, 30K history | 39.2 s | 171 s |
| heavy mix, total output | 48.0 tok/s | 9.9 tok/s |
| errors, memory refusals, guard trips | 0 | 0 |

All ten conversations were resident from 60 s to the end of the window. Available memory never went below 29.9 GiB under load. The table's count of conversations at once is ten.

The cost, stated plainly: with the 32 GiB pool the two 180K-token streams of the heavy mix got no first token inside 20 minutes, and cold first turns of 30K and 100K tokens took longer than on the four-slot server.
