# Apple M2 Ultra, 128 GB: measured 2026-11-30 (not supported yet)

Chip: Apple M2 Ultra, 76 GPU cores, 128 GB unified memory, macOS 26, on the second 128 GB test Mac.

- Engine: ragon-serve, Metal backend, commit 1046e99 (the same head as the M5 Max rows), built on the machine.
- Method: the same recipe as the M5 Max rows: a 32K prompt, 400 greedy tokens, three runs.
- Date: 2026-11-30 (setup began 2026-11-29).

## Result

The engine does not run correctly on this chip generation (Apple GPU family 8): the default prefill attention is not deterministic and produces wrong text, the drafter accepts 1.00 token a step, and a prefill pass of 9 to 10 tokens returns NaN logits. With the flash path off, the plain 32K greedy output matches the M5 Max token for token, at 258 tok/s reading and 21.7 tok/s writing without the drafter; that path is not safe for graded runs.

Until a fix for this chip generation lands, the release table lists the family as a client of a node (reason: chip generation) and carries no speed figure.
