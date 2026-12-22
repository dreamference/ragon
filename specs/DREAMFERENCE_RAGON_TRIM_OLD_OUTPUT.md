# Ragon: drop old tool output (trimming)

*Design, nothing built. The owner approved the rollout on 2026-11-30 (DECISIONS, "drop old tool output = ONE mechanism for all tiers"): one mechanism for every tier, trimming in batches so the prompt prefix stays reusable, on by default on the compact tier (32 GB, and 48 GB if that becomes a tier), off on 64 and 128 GB until the A/B of §9.2 shows no quality loss, then on everywhere in the next release. This also answers Digest question 4 (yes). The compact tier is the owner's ruling of the same day: one conversation, the same model, no smaller quantisation, shipping in the first release after 12-18.*

In this document **trimming** means the following. In what `ragon` sends to the model, every command output older than the last N steps is replaced by one line, the **stub**, which names the command, its exit code and size, and where the whole output is kept. The user's transcript and the session's rollout keep every output in full. The point is fewer compactions, and less lossy ones, in a conversation that fills its window.

Related: [CONTEXT_BUDGET](./DREAMFERENCE_RAGON_CONTEXT_BUDGET.md) §4.1 (masking by size, built, off), [COMPACTION](./DREAMFERENCE_RAGON_COMPACTION.md) §13 (drop-first compaction, built, off) and §12.1/§14 (turn-end compaction, on), [Digest](./DREAMFERENCE_RAGON_OUTPUT_PREPROCESSING.md) P4 and §2.6 (`hide_old`, built, off). Trimming **replaces** these three output-hiding rules (§7).

## 1. What was learned before

| What | Where | Result | What it means here |
|---|---|---|---|
| Masking by size (view only, high mark 0.85·limit, low mark 0.50, at least 16,000 tokens per step, last 10 kept, outputs under 600 characters exempt) | CONTEXT_BUDGET §4.1, §8.1 | one round, no difference | the batch shape works and is already in the leaf crate; on its own it rarely fired at the 49,152 limit |
| Drop-first compaction (all outputs but the last 10, in place, only when Codex is about to compact, accepted when the result is ≤ 85 % of the limit) | COMPACTION §13, §14.3 | kept off: fewer mid-turn summaries, but a turn ended above the threshold with no record, and one session timed out | the in-place path is the right hook for "Codex wants to compact"; its trigger alone comes too late |
| Hide old (every step, a sliding window of 10) | Digest P4, `window.rs`; SWE slice 1 on one GB10 | 20/29 against 20/29 off; input tokens −25 % per task, but uncached input 54K → 528K per task (10×), cache hits 98 % → 73 %, agent time 5 h → 8.2 h, 9 tasks never ran within the 6 h cap | **a window that slides every step rewrites the prompt prefix every step**. The cost is re-reading, not tokens. Trimming must be in batches |
| Prefix reuse on the hybrid model | CONTEXT_BUDGET §1.7 | a change in the middle re-reads from the deepest state kept at or before the first changed item | the cost of a batch is the tokens after that state, divided by the prefill rate (§5) |

## 2. Terms

- **Step.** One tool call and its output: a `function_call`/`function_call_output` pair, or a `custom_tool_call`/`custom_tool_call_output` pair. Parallel calls in one response are one step each. A step's age is the number of steps after it.
- **Head** (`H`). The tokens of the session's first request: instructions, tools and the task. It is 13,150 on the first SWE task of the context-cap run (`sympy-12096`), and about 14.4K on the Mac for the system prefix alone. Instructions and tools are not history items, so the leaf crate derives H from what the trimming hook passes it (§5): `size` (the server's count for the last request plus Codex's estimate since, `get_total_token_usage`) less the estimated tokens (bytes / 4, as masking counts) of every history item after the first user message. It does this at the first call that sees a tool output and stores the result in the session's state file. A resumed session reads H from there. If the state file is gone, H is derived again the same way from the resumed history, not taken from the resumed first request.
- **Limit** (`L`). The token count at which the model of the **current step** compacts, read at every call and never stored: `step_context.settings.model_info.auto_compact_token_limit()`, the smaller of the configured `model_auto_compact_token_limit` and 90 % of that model's window. The launcher's configured value (the last `-c` on the command line, then `config.toml`, then 60 % of the KV pool) is already inside it. 49,152 in the SWE harness; 29,491 at a 32K window and 44,236 at a 48K window (the 90 % clamp); 94,144 on the default full-tier interactive session. With no known limit, nothing is trimmed.
- **Room** (`R = L − H`). What the conversation may use before Codex compacts.
- **Old.** An output is old when it is **outside the last N steps, or outside the keep budget**. Counting back from the newest output, an output stays whole while it is among the last N steps and the outputs kept so far, itself included, total at most **0.30·R** tokens. The newest output always stays whole. A per-output cap of 8,000 tokens already exists in Codex (`TOOL_OUTPUT_TOKEN_LIMIT`).

**N by tier.** N = **10** on the full and entry tiers. That is P4's owner value, the published best of the observation-masking study (arXiv 2508.21433, window 10 on SWE-bench Verified), and the value masking and drop-first already use. N = **6** on the compact tier. There, R is about 16K tokens at a 32K window (16.3K with the SWE head); ten outputs of 1,600 tokens fill all of it, so a window of 10 would never leave room to free. The budget is 0.30·R, not more, so a batch can always clear the minimum step: at the trigger (0.70·R above the head) the kept outputs hold at most 0.30·R, leaving 0.40·R for calls, messages, stubs and what the batch frees. With a budget of 0.5·R, one 8,000-token output at 32K would fill it, and the batch could free at most about 3.2K against a 3.3K minimum, so it would always be declined. The keep budget is what makes one rule fit every window: on the full tier it almost never binds, and at 32K it binds whenever the last outputs are large. The tier is not detected. N follows from the server's reported window at launch, `max_model_len` (§6), and stays for the process. The keep budget is a share of the live R, so after a switch to a smaller limit it binds sooner without a new N.

## 3. The stub

One line, deterministic (the same output gives the same bytes every time, so a trimmed item never changes again), at most **200** characters. Masking's tests found that a 400-character placeholder gives back most of the gain.

```
[old output trimmed: <command, one line, ≤ 60 chars> · exit <code> · <lines> lines, <size> · full copy: <path>]
```

Example (151 characters): `[old output trimmed: pytest tests/test_core.py -x · exit 1 · 214 lines, 9.6 KB · full copy: ~/.ragon/masking/outputs/call_672424dbc5544ca0bb0e78ca.txt]`

- **Command**: as drop-first builds it: `cmd` or `command` of the arguments, else the tool's name and arguments, else a custom tool's input. On one line, cut to **60** characters with `…`. The fixed text and the sizes take about 70 characters, and a real copy path about 58 (`~/.ragon/masking/outputs/` and a 29-character call id), so 80 characters would break the 200 limit. The formatter shortens the command further if an unusual path or size needs it.
- **Exit code**: from the output's header when it names one. It is written `exit ?` when unknown, so the failed-command signal survives the trim.
- **Size**: lines and bytes of the output as the model saw it.
- **Where the full output is kept**: one store, masking's existing `$CODEX_HOME/masking/outputs/<call_id>.txt`, pruned after **30 days** by the code that prunes it today. When Digest made a raw file for this output, the copy is that raw output, copied at trim time. That makes the retention one rule (Digest's raw files live 1 day). The stub shows the path with `~` for the home directory.
- **No "re-run" wording.** Re-running a command re-pays the output. Reading the copy back is also a new output, and it then falls under the same rule.
- **A resumed session whose copy is gone** keeps the stub unchanged (it is deterministic); `cat` then fails, and the agent re-runs the command if it needs the output. The rollout still holds every output in full (COMPACTION §13.3).

One sentence is added to the instructions when trimming is on, about 45 tokens: *"Old command outputs are replaced by a one-line note with the path of a full copy; read the copy if you need it again, and end a command with `# keep` if its output must stay in view."*

## 4. What is never trimmed

Only tool **outputs** are touched. The call items, the arguments, every message and every summary are never changed.

1. **User messages** and **the agent's messages**, including its reasoning items and the summary of an earlier compaction. Codex keeps these as message items, which trimming does not read. (`ragon` runs with reasoning effort `none`, so reasoning items are rare, but they are covered.)
2. **The last failing output**: the most recent output whose header names a nonzero exit code, at any age. Only one; an older failure is trimmed normally, and its stub keeps the exit code.
3. **Outputs the agent marked as needed**: a command whose text ends with a shell comment `# keep`. The mark is read from the call's arguments alone, so no schema, tool or patch changes, and it is harmless to the shell. At most **3** marked outputs are kept; a fourth mark releases the oldest. A mark is honoured from the next batch on. It never restores a stub in place, because that would rewrite the prefix.
4. **Short outputs**: under **600** characters, as in masking and drop-first. The stub would save almost nothing.
5. **Everything in the last N steps and the keep budget** (§2).

## 5. When trimming happens: batches

Trimming happens only in **batches**. Between two batches the view is byte for byte the same, apart from what the conversation appends. The boundary (the trimmed call ids) is stored in the session's state file (`$CODEX_HOME/masking/<first call_id>.json`, masking's existing store), so a resumed session renders the same view.

**No room.** If `R ≤ 0` (`H ≥ L`), trimming leaves the history and its stored boundary unchanged. The compaction entry reports the call as unhandled in every phase, including `PostTurn`, and Codex runs its size summary. The request entry leaves the history unchanged.

**The marks**, as shares of the room R, so the same rule fits a 32K window and a 94K limit:

- **trigger**: the context reaches `H + 0.70·R`;
- **target**: a batch trims every output that is old at that moment, which in practice brings the context to about `H + 0.35·R`;
- **minimum step**: a batch is applied only when it frees at least `0.20·R`. Otherwise nothing changes, and Codex compacts at L as it does today. This is the thrash guard of drop-first and masking.

| Window or limit | L | R (H = 13.2K) | trigger | after a batch | minimum step | freed per batch |
|---|---|---|---|---|---|---|
| compact, 32K window | 29,491 | 16.3K | 24.6K | ~18.9K | 3.3K | ≥ 3.3K, typically ~5.7K |
| compact, 48K window | 44,236 | 31.0K | 34.9K | ~24.1K | 6.2K | typically ~10.9K |
| SWE harness (limit 49,152) | 49,152 | 36.0K | 38.4K | ~25.8K | 7.2K | typically ~12.6K |
| full tier, interactive (60 % of the pool) | 94,144 | 80.9K | 69.9K | ~41.5K | 16.2K | typically ~28.3K |

On the full tier the minimum step matches masking's 16,000. On the compact tier the 0.85/0.50 marks and the fixed 16,000 tokens would never fire (16,000 is the whole room). That is why the marks are shares of R.

**Two entry points, one rule.** Both call one method on the live history, `ragon_trim(model, turn_end)`, which passes the leaf crate the items, `size`, the model's limit L and whether this is a turn-end compaction. The marks are computed from that L in the call. The process-wide policy, which the launcher sets once, holds only what does not depend on the model: whether trimming is on, N, the constants and the folder.

1. **Before each request**, in `run_turn`, just before the request's input is built from the history. If the context, as estimated from the last reported usage plus what was appended, is at or past the trigger, a batch runs. It replaces the outputs in the live history (the rollout keeps them) and stores the state. The server's next usage report is then smaller, so Codex does not reach L. This is the normal path. A batch that is declined here changes nothing and the request goes out as it is.
2. **When Codex wants to compact because of size**, in `run_auto_compact` with the reason `ContextLimit`:
   - **At or past the trigger**, the same batch runs. It is accepted when it frees at least the minimum step. Otherwise the history is left whole and Codex's summary runs, as today.
   - **Below the trigger, at a turn end** (phase `PostTurn`), the hook reports the compaction as handled and changes nothing: with trimming on it is not needed yet (§7.2).
   - **Below the trigger, in any other phase**, Codex's summary runs. The guardian's review sessions can ask for this when new evidence overflows a request, so a low count alone does not mean a turn end.

The request hook of patch `0021` (`for_prompt_annotated`) no longer decides anything. It only shows the stubs already in the state file, which a resumed session needs, so it needs neither `size` nor a limit.

**A model switch inside a running session.** The items and `size` can be the same before and after a switch, so they cannot tell the hook that the limit changed. Two facts in the pinned Codex source decide where L is read:

- `turn_context.model_info()` is frozen at the start of the turn, while a step may use a newer model. The step's settings are the live ones.
- When the context is already over the new model's limit, Codex compacts **with the previous model** (reason `ModelDownshift`; `CompHashChanged` works the same way), and the step handed to `run_auto_compact` carries the previous model's limit. The hook must not judge by it, so for these two reasons it is skipped and Codex's summary runs, as it does without trimming.

With H = 13.2K, a session that goes from L = 94,144 (trigger 69.9K) to L = 29,491 (trigger 24.6K) behaves as follows:

| Size at the switch | With the old limit | With the live limit |
|---|---|---|
| 20K | no change | no change |
| 26K (over the new trigger, under the new L, so Codex does not compact) | no change | a batch before the next request |
| 26K at a turn end on the new model | handled, no change | a batch, or the summary when the batch is declined |
| 40K (over the new L) | handled, no change: the compaction would be lost | hook skipped, the previous model writes the summary |

The last row costs one summary where a batch might have been enough. That is accepted: a switch is rare, and it is what Codex does today. A switch to a larger limit raises the trigger; outputs already trimmed stay trimmed.

**The cost of a batch** is one re-read. The first request after the batch re-reads from the deepest kept state at or before the first newly trimmed item:

`seconds = (tokens after the batch − resume point) / prefill rate`

The first trimmed item of a batch is the oldest output not yet trimmed: right after the head for the first batch, and right after the previous boundary for later ones. So the resume point is at least H on the GB10 whenever the engine keeps a state at the end of the first request.

| Box (rate, source) | Resume point | compact 32K | compact 48K | SWE 49,152 | full 94,144 |
|---|---|---|---|---|---|
| GB10, ragon-engine (2.6K tok/s idle; eng-auto-prefix DESIGN §2.2, design figure) | head (states at the first two message ends today; plus rungs every 16,384 from 0.9.10) | 5.7K → **2.2 s** | 10.9K → **4.2 s** | 12.6K → **4.8 s** | 28.3K → **10.9 s** |
| GB10, earlier server (1,450 tok/s at 19K; CONTEXT_BUDGET §1.7, measured) | head | 3.9 s | 7.5 s | 8.7 s | 19.5 s |
| Mac, M5 Max (~1,000 tok/s at 10–25K; est-metal-paged, measured) | **best**: a state kept at the head | 5.7 s | 10.9 s | — | — |
| Mac, M5 Max | **worst**: from zero (4 snapshots a slot, taken at each request's start of feeding, its last turn header and its end, and the least recently used replaced: the head's is gone within two requests) | 18.9K → 19 s | 24.1K → 24 s | — | — |
| Mac, M5 Pro (~430 tok/s; 75 s at 32K, measured; faster at shorter lengths, so these are upper bounds) | best / worst | 13 s / 44 s | 25 s / 56 s | — | — |

On the GB10 a later batch may resume deeper than the head, because 0.9.10's rungs sit every 16,384 tokens. The figures above are therefore its upper bounds.

**What a batch replaces.**

- Measured summaries on the GB10, with the compaction request cache-hot (patch 0027) and the summary capped at 800 words: turn-end median **53.5 s**, mid-turn **61–98 s** (COMPACTION §14.3).
- A Mac summary is the same re-read plus about 1,000 generated tokens.
- A batch on the GB10 costs 2–11 s, and nothing is summarised.

On the Mac, the worst case at 32K is about one batch every 0.35·R of growth (about 4 steps at 1.5K tokens per step) at up to 44 s on an M5 Pro. That is comparable to the summaries it saves. **The Mac therefore needs the head state kept** (question 1): the Mac engine keeps the state at the end of the first request pinned, as one of its `RAGON_METAL_SNAPSHOTS`, and never evicts it. (Snapshot placement and replacement are read from `src/serve/metal_serve.mm` on the engine branch `eng/metal-apple8`: `save_snap` replaces the one used longest ago.) That brings a batch to 13 s or less at 32K on an M5 Pro, and to about 6 s on an M5 Max. The Mac's automatic prefix sharing (row R5 of est-metal-paged, 3.5 days) would give the same and more, but later.

**The stubs add up.** Each stub costs about 50 tokens, so 100 trimmed steps cost about 5K. At a 32K window that is a third of the room. Trimming delays compaction; it does not end it. When a batch can no longer free the minimum step, Codex's summary runs as today. After a summary the history is new, and trimming starts again on it.

**When the last N alone exceed the room** (possible at 32K, with six large outputs): the keep budget trims within the window down to the newest output (§2). If the newest output, the last failing output and the marked outputs alone are over the trigger, the batch frees less than the minimum step, and the summary runs.

## 6. Settings

- **One switch:** `ragon_trim_old_output` in the Dreamference config file and `DREAMFERENCE_RAGON_TRIM_OLD_OUTPUT` (`1`/`0`), and a line in `ragon settings`. Precedence, as for the other switches: the variable, then the config key, then the tier default.
- **The tier default** comes from the server's reported context size: the `max_model_len` that `compaction.rs` already reads (`limit_for`). Trimming is **on when it is at most 65,536** (the compact tier's 32K and 48K windows) and **off above that**, until the A/B passes (§9.2). Then the default becomes on for every size in the next release, and the size test goes.
- **The user override:** the same switch, either way. Nothing else is tunable from outside. N, the keep budget and the marks are constants in the leaf crate (`TrimPolicy`), named in the log.
- **Benchmarks always set the switch explicitly**, in every arm. Otherwise the size default would silently turn trimming on in any capped-window run on a GB10, including the context-cap test's "32K without trimming" arm. The SWE harness gets `run --trim-old-output on|off`. It is required whenever the run caps the window. It is recorded in the manifest as `trim_old_output`, and `--against` prints `differs: trim_old_output`.

## 7. How it combines with what exists

### 7.1 The three older rules become one

| Old rule | What happens to it |
|---|---|
| Masking by size (`[ragon_mask]`, `ragon_mask_tool_output`) | Its store, saved copies, state file and the 0021 replay of stored stubs become trimming's. The old key reads as an alias of the new switch for one release, with one log line, and is then removed. |
| Drop-first compaction (`ragon_drop_old_outputs`) | Its call in `run_auto_compact` (0026), its command extraction for the stub and its resume replay (`show_dropped`) become trimming's second entry point. Alias for one release, then removed. |
| Hide old (`[digest] hide_old`, `DREAMFERENCE_DIGEST_HIDE_OLD`) | **The sliding mode is deleted.** It is the measured 10× uncached failure. P4's owner value (the last 10 outputs whole, a separate setting, off by default) carries over as N = 10 and the one switch. The key is an alias for one release. |

All three are off by default today, so no user's behaviour changes when they merge.

### 7.2 Codex's compaction and turn-end compaction

- **Codex's summary** stays the fallback: trimming only postpones it. The ledger hook (COMPACTION §10.1) runs after every real summary, as before. A batch is not a compaction to the ledger, the nightly audit or `compacted` counts, like drop-first's drop (COMPACTION §13.3/13.4). The SWE report therefore counts batches separately (§9).
- **Turn-end compaction** (on by default, `TURN_END_SHARE_PERCENT`, about 53 % of L) fires below the trim trigger (70 % of R above the head). With trimming on, the compaction entry treats a turn-end call below the trigger as handled (§5). Above the trigger it trims instead of summarising when the batch is accepted. On the compact tier this matters: at a 32K window, turn-end's threshold sits at about 15.6K, barely above the head, and without this rule it would summarise after nearly every turn. On the full tier trimming is off until the A/B, so turn-end behaves as today. The interactive check of §9.3 measures the two together before the default changes there.

### 7.3 Digest

Digest acts once, when an output arrives: it shrinks a long output to its digest and keeps the raw file. Trimming acts later, on outputs that have grown old: it turns a digest, or a short raw output over 600 characters, into a stub. The order is the leaf crate's `apply` order: Digest (already applied to the item), then trimming. Digest's P4 line points here.

### 7.4 Loop guard

Not affected. The loop guard caps each response and watches the streamed text for repetition (docs/dev/loop-guard.md). Stubs and reads of saved copies are input, and a re-run of a trimmed command is an ordinary call.

## 8. Where the code lives

| Part | Where | Size |
|---|---|---|
| Rule, stub, marks, state, both entry points | `ragon-rs/masking` (`ragon-masking`, leaf crate): new `trim.rs`; `dropping::drop_first` gains the arguments `limit: Option<i64>` and `turn_end: bool` and calls it; `lib.rs::apply` loses `size` and only shows the stored stubs; both stop calling the masking/window/drop rules | ~450 lines + ~400 lines of tests |
| Switch, tier default from `max_model_len`, instruction sentence, aliases, `ragon settings` line | launcher: `ragon-rs/src/trim.rs`, replacing the switch code in `mask.rs`, `compaction.rs::prepare_drop` and `digest.rs::set_window` | ~150 lines |
| SWE flag, manifest field, report lines | the SWE harness | ~60 lines |
| Codex patches | `0021` and `0026` become **one patch** (one mechanism, and one file header less): the `ragon-masking` dependency and `apply` as today, `ragon_trim` in `history.rs`, its call before each request, and its call in `run_auto_compact` | 946 + 982 = 1,928 bytes become **1,981 (+53)**; the series goes from 132,366 to **132,419** as counted by `tests/test_codex_branded_builder.py`, under its cap `< 132,500`, which stays |
| Mac head state (question 1) | engine repository, `metal_serve`: keep the first request's end state pinned | ~1 day, through the engine publish queue |

The byte counts are measured, on a draft of the merged patch that applies to the pinned source (`rust-v0.158.0`) with the rest of the series after it. The draft has not been compiled; row T3b does that. 80 bytes are left under the cap, so a fix that needs more goes to the owner as a cap change. The two calls are:

```rust
// run_turn, before the request's input is built
sess.state.lock().await.history.ragon_trim(&step_context.settings.model_info, false);

// run_auto_compact, where 0026 is today
if matches!(reason, CompactionReason::ContextLimit)
    && sess.state.lock().await.history.ragon_trim(&step_context.settings.model_info, matches!(phase, CompactionPhase::PostTurn))
{
    sess.recompute_token_usage(turn_context).await;
    return Ok(());
}
```

What needs no patch bytes: the `# keep` mark is read from the call's arguments, and the instruction sentence is the launcher's.

A visible notice in the TUI would need a patch, so there is none (§10).

## 9. Tests and measurements

### 9.1 Tests that never touch a real machine

All are unit or fixture tests; no model server is used.

1. **Selection:** last N and the keep budget (including the binding case: at 32K, one 8,000-token output among the last 6 is trimmed from the window except when it is the newest, and the batch clears the minimum step), short outputs, the last failing output (only the most recent), marks (cap 3, the oldest released, honoured from the next batch only), messages, reasoning and summaries never touched.
2. **Stub:** byte-identical for the same input; at most 200 characters with a 60-character command and a real 29-character call id; exit code present or `?`; path under `~`; no "re-run" text.
3. **Batch stability (the prefix test):** a fixture rollout of 120 steps is rendered request by request. Between two batches each request must extend the previous one byte for byte. A batch may change the view only from its first newly trimmed item. The number of batches and re-read tokens per batch must match the §5 table for the 32K, 48K, 49,152 and 94,144 limits.
4. **Head and minimum step:** H derived from `size` and the items, stored, and derived again on a resume without a state file; a batch that frees less than 0.20·R changes nothing, and the compaction entry then lets the summary run. Below the trigger, a turn-end call is handled with no change, and a call in any other phase lets the summary run.
5. **Resume:** a session resumed from its rollout and state file renders the same view. A missing copy leaves the stub unchanged.
6. **Settings:** the size default (65,536 on, 65,537 off) read from a fake `/v1/models`; precedence variable > config > default; the three old keys act as aliases with one log line; the SWE harness refuses a capped run with no `--trim-old-output`.
7. **Store:** Digest's raw file copied at trim time; pruning after 30 days.
8. **Patch cap:** `tests/test_codex_branded_builder.py` green with its cap unchanged (+53 bytes, §8).
9. **A model switch in one running session**, in two layers:
   - *Leaf crate:* one process, one policy set once, one state folder, and the **same items and the same size** (26,000, H = 13.2K). With limit 94,144 the call changes nothing (`turn_end` true: handled; false: not handled). With limit 29,491 it runs a batch. Then back to 94,144: no new batch, and the stubs stay byte for byte. Two sessions with different limits, called in turn, do not affect each other. No limit: nothing changes.
   - *Codex core* (against the patched source, a mock model server and two models with those limits; no real machine): the four rows of the §5 switch table in one session each, without a restart. The 26K case must send stubs in the first request to the new model, with no summary. The 40K case must produce exactly one summary, asked of the previous model, and must not be reported as handled. One more case changes the model between two steps of the same turn: the next request must follow the new step's limit, not the turn's first one.
10. **Nonpositive room:** With protected-only history, run both cases separately: `H = L` (the minimum saving is zero) and `H > L`. In each case both trimming entry points leave the history and stored boundary byte for byte unchanged. The leaf compaction hook returns unhandled even at `PostTurn`, and the patched Codex fixture observes exactly one size summary.


### 9.2 The A/B on a GB10 (gates the default on 64 and 128 GB)

**The rule, fixed before measuring** (it is copied unchanged into the run report, and nothing is retried to change its outcome):

- **Set-up:**
  - one GB10 box, one REF, one engine build, the full window;
  - the 39-task slice (s1, the same list as the context-cap test);
  - 3 repetitions per arm, interleaved (off, on, off, on, off, on);
  - the switch set explicitly in both arms;
  - the same per-run time cap in both arms.
- **Scoring:** a timeout or a task that never ran counts as **unresolved** in its arm. The hide-old arm lost 9 tasks to the cap; that must count.
- **Spread:** S = the largest minus the smallest resolved count of the three off repetitions, and **at least 3**. The s1 band over 7 production runs was 25 to 30, so three repetitions can show less by luck.
- **Pass, all of these:**
  1. mean resolved (on) ≥ mean resolved (off) − S/2;
  2. at most 2 tasks resolved in all three off repetitions and in none of the on repetitions;
  3. median wall time per task (on) ≤ 1.10 × off;
  4. uncached input tokens per task (on) ≤ 1.5 × off;
  5. prompt-cache hit share (on) ≥ off − 10 points (the sliding failure was 98 % → 73 %);
  6. median steps per task (on) ≤ 1.15 × off (the masking study saw summaries make runs 13–15 % longer; trimming must not do the same through re-runs).
- **Reported, not gating:**
  - input tokens per task (expected down);
  - batches per task and tokens freed;
  - re-read tokens and seconds per batch (against §5);
  - re-runs of trimmed commands (the same command text after its stub);
  - reads of saved copies;
  - `# keep` marks;
  - summaries per task.
- **Outcome:** all six pass → on by default everywhere in the next release (the owner's rule). Any one fails → stays off on 64 and 128 GB, and the result goes to the owner.

**Full context** means the window the box serves. The compaction limit is question 2. The recommended default is the SWE harness's standard 49,152, so the numbers compare with every night and trimming fires more often than interactively (a stricter test).

Cost: 39 × 6 = 234 task runs, about 3.5 h per 39 tasks at 2 in parallel, so about 21 h. That is two nights on one box, or one night each on two identical boxes with the arms split by repetition, not by arm.

### 9.3 The third arm of the context-cap test, and the interactive check

- **(b) 32K window + trimming:** the context-cap test (one box at a 32K window, another at 48K, the s1 list in the seeded order, launcher 0.9.9 with the harness limit) gets a third arm: the 32K window with `--trim-old-output on`, same list, same order, same box. Its 32K arm is re-labelled `--trim-old-output off` explicitly. Read against the 32K arm with the same rule as §9.2, except the time line (the compact tier's case is quality at the same window). Compactions per task are expected down. This arm is the compact tier's evidence, and it can run before the GB10 A/B.
- **The Mac gate run (M2)** (on the Mac gate box, no root needed): two arms, 32K window, trimming off and on, the same 5 tasks of the s1 list, one repetition. The rule is fixed before measuring. The compact default stays on only if (1) the median re-read per batch is ≤ 15 s, and (2) the on arm's median session wall time is ≤ 1.10 × the off arm's. The re-read comes from the server log, the request's prefill time after a batch. The box is an M5 Max; a 32 GB Mac is slower, so the bound is set below the M5 Pro's best case of 13 s plus margin. With question 1's pinned head state this is expected to pass (≈ 6 s at the M5 Max rate). Without it, the worst row of §5 (19 s) fails it.
- **The interactive check** before the full-tier default changes: `scripts/turn_end_compaction_bench.py`, two arms (turn-end on, with and without trimming), 2 tasks × 2 repetitions, recording turn-end summaries, batches and session wall time.

## 10. What the user sees

- **In the TUI:** nothing changes in the transcript; every output stays in full on screen. The context-left figure rises after a batch, and the "compacting" notices come later and less often. No new line is printed (that would need a patch).
- **The one switch** appears in `ragon settings`, with the tier default named ("on: this server serves 32,768 tokens").
- **The agent** sees stubs in place of old outputs and reads the copy when it needs one.
- **The log** `$CODEX_HOME/masking/trim/log.jsonl` has one line per batch (tokens before and after, items trimmed, the entry point). `ragon doctor` names the switch and its source.

## 11. Row plan

Rows are small enough for a Ragon route row (one leaf-crate or launcher change with its tests) and are tried there first. When a row's Ragon task fails or is refused, a cheap-model fallback worker takes it with the same brief. Days are working days from the start date.

| Row | What | Files | Days | Needs | Route / fallback |
|---|---|---|---|---|---|
| T1 | Selection rule and stub: `trim.rs`, `TrimPolicy`, tests 1, 2 | `ragon-rs/masking` | 0.5 | — | Ragon / cheap model |
| T2 | Marks as shares of R, minimum step, state boundary, prefix-stability fixture test 3 | `ragon-rs/masking` | 0.5 | T1 | Ragon / cheap model |
| T3 | Leaf-crate entry points: `drop_first` with `limit` and `turn_end`, `apply` without `size`, turn-end below the trigger, resume, marks, tests 4, 5, 7 and the leaf halves of 9 and 10. Lands together with T3b (the signatures change) | `ragon-rs/masking` | 0.5 | T2 | Ragon / cheap model |
| T3b | The merged Codex patch (§8), compiled on a build host; test 8 and the Codex halves of 9 and 10; every mention of patch 0026 updated (`scripts/swe_bench_ab.sh`, `scripts/turn_end_compaction_bench.py`, `docs/dev/codex-build.md`) | `codex-patches`, `codex-tests` | 1 | T3 | cheap model |
| T4 | Launcher: switch, size default, precedence, aliases, instruction sentence, `ragon settings`, test 6 | `ragon-rs/src` | 0.5 | T3b | Ragon / cheap model |
| T5 | SWE harness: `--trim-old-output`, manifest, report lines of §9.2 | the harness | 0.5 | T4 | Ragon / cheap model |
| T6 | Engine: pinned head state on the Mac (if question 1 says yes; part of slice 1 then) | engine `metal_serve` | 1 | — | engine lane |
| M1 | Context-cap third arm (32K + trimming) | — | 1 (one day window) | T5 | measurement job |
| M2 | Mac gate run (§9.3, fixed rule) | — | 0.5 | T4, T6 | measurement job |
| **Slice 1** | T1–T5 merged (and T6 when question 1 says yes), the compact tier's default on only if M1 and M2 pass: **ships with the compact tier in the first release after 12-18** | | **3.5 of rows + 1 of review and merge; then M1 and M2** | | |
| M3 | GB10 A/B (§9.2) | — | 2 nights | slice 1 | night arms |
| M4 | Interactive check (§9.3) | — | 0.5 | slice 1 | measurement job |
| T7 | On by default everywhere (drop the size test) when M3 and M4 pass | `ragon-rs/src` | 0.1 | M3, M4 | Ragon |
| T8 | Remove the three aliases and the old rules' code | `ragon-rs/masking`, `ragon-rs/src` | 0.5 | one release after T7 | Ragon / cheap model |

Order: T1 → T2 → T3 with T3b → T4 → T5, with T6 in parallel on the engine. The first dates (merged by 12-05) have passed without a start; new ones are set when the owner has answered §12. Then M1 and M2, M3 on the next two free nights, and M4. Slice 1 needs T1–T5, and T6 when question 1 says yes. M1 (quality) and M2 (Mac seconds) decide whether the compact default stays on in that release. If either fails, the code stays and the compact default is turned off (question 6).

## 12. Open questions for the owner

All six are still open (2026-12-22). Each stands alone, the recommended default first: `scratch/reports/spec-trim-old-output-questions.md` in the coordinator's directory. In short:

1. Mac head state pinned (yes);
2. the A/B compaction limit (49,152);
3. `# keep` marks (yes, 3);
4. old switches folded (yes, aliases for one release);
5. turn-end compaction deferring to trimming where trimming is on (yes);
6. if M1 or M2 fails, the compact default (off, code kept).
